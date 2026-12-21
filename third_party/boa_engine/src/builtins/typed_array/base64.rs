//! `Uint8Array` base64 and hex conversion: `Uint8Array.fromBase64`, `Uint8Array.fromHex` and
//! `Uint8Array.prototype.{toBase64, toHex, setFromBase64, setFromHex}`.
//!
//! HIWAVE PATCH (uint8array-base64): Chrome 148 ships these; Boa had none. See `patches/uint8array-base64.md`.
//!
//! [spec]: https://tc39.es/proposal-arraybuffer-base64/spec/

use std::sync::atomic::Ordering;

use super::{TypedArray, TypedArrayKind};
use crate::{
    Context, JsArgs, JsNativeError, JsObject, JsResult, JsString, JsValue,
    builtins::array_buffer::utils::{SliceRef, SliceRefMut},
    js_string,
    object::{JsUint8Array, ObjectInitializer},
    property::Attribute,
};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const ALPHABET_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Clone, Copy, PartialEq)]
enum LastChunk {
    Loose,
    Strict,
    StopBeforePartial,
}

/// What `FromBase64` / `FromHex` produced: the bytes decoded before any error, how many code units were consumed,
/// and whether a SyntaxError is owed.
struct Decoded {
    read: usize,
    bytes: Vec<u8>,
    error: bool,
}

fn is_ascii_whitespace(unit: u16) -> bool {
    matches!(unit, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

fn skip_whitespace(s: &[u16], mut index: usize) -> usize {
    while index < s.len() && is_ascii_whitespace(s[index]) {
        index += 1;
    }
    index
}

fn sextet(unit: u16, url: bool) -> Option<u8> {
    let table = if url { ALPHABET_URL } else { ALPHABET };
    let byte = u8::try_from(unit).ok()?;
    table.iter().position(|&c| c == byte).and_then(|p| u8::try_from(p).ok())
}

/// `DecodeBase64Chunk ( chunk, throwOnExtraBits )`; `None` is the SyntaxError.
fn decode_chunk(chunk: &[u8], throw_on_extra_bits: bool) -> Option<Vec<u8>> {
    let mut n: u32 = 0;
    for i in 0..4 {
        n = (n << 6) | u32::from(chunk.get(i).copied().unwrap_or(0));
    }
    let b = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
    match chunk.len() {
        2 => (!throw_on_extra_bits || b[1] == 0).then(|| vec![b[0]]),
        3 => (!throw_on_extra_bits || b[2] == 0).then(|| vec![b[0], b[1]]),
        _ => Some(b.to_vec()),
    }
}

/// `FromBase64 ( string, alphabet, lastChunkHandling [ , maxLength ] )`.
fn from_base64(s: &[u16], url: bool, mode: LastChunk, max_length: usize) -> Decoded {
    let mut out = Decoded { read: 0, bytes: Vec::new(), error: false };
    if max_length == 0 {
        return out;
    }
    let length = s.len();
    let mut chunk: Vec<u8> = Vec::with_capacity(4);
    let mut index = 0;
    loop {
        index = skip_whitespace(s, index);
        if index == length {
            if !chunk.is_empty() {
                if mode == LastChunk::StopBeforePartial {
                    return out;
                }
                if mode == LastChunk::Loose && chunk.len() != 1 {
                    // `decode_chunk` cannot fail without `throw_on_extra_bits`.
                    out.bytes.extend(decode_chunk(&chunk, false).unwrap_or_default());
                } else {
                    out.error = true;
                    return out;
                }
            }
            out.read = length;
            return out;
        }
        let unit = s[index];
        index += 1;
        if unit == u16::from(b'=') {
            if chunk.len() < 2 {
                out.error = true;
                return out;
            }
            index = skip_whitespace(s, index);
            if chunk.len() == 2 {
                if index == length {
                    if mode == LastChunk::StopBeforePartial {
                        return out;
                    }
                    out.error = true;
                    return out;
                }
                if s[index] == u16::from(b'=') {
                    index = skip_whitespace(s, index + 1);
                }
            }
            if index < length {
                out.error = true;
                return out;
            }
            match decode_chunk(&chunk, mode == LastChunk::Strict) {
                Some(decoded) => out.bytes.extend(decoded),
                None => {
                    out.error = true;
                    return out;
                }
            }
            out.read = length;
            return out;
        }
        let Some(value) = sextet(unit, url) else {
            out.error = true;
            return out;
        };
        let remaining = max_length - out.bytes.len();
        if (remaining == 1 && chunk.len() == 2) || (remaining == 2 && chunk.len() == 3) {
            return out;
        }
        chunk.push(value);
        if chunk.len() == 4 {
            out.bytes.extend(decode_chunk(&chunk, false).unwrap_or_default());
            chunk.clear();
            out.read = index;
            if out.bytes.len() == max_length {
                return out;
            }
        }
    }
}

fn hex_value(unit: u16) -> Option<u8> {
    match u8::try_from(unit).ok()? {
        c @ b'0'..=b'9' => Some(c - b'0'),
        c @ b'a'..=b'f' => Some(c - b'a' + 10),
        c @ b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// `FromHex ( string [ , maxLength ] )`.
fn from_hex(s: &[u16], max_length: usize) -> Decoded {
    let mut out = Decoded { read: 0, bytes: Vec::new(), error: false };
    if s.len() % 2 != 0 {
        out.error = true;
        return out;
    }
    while out.read < s.len() && out.bytes.len() < max_length {
        let (Some(hi), Some(lo)) = (hex_value(s[out.read]), hex_value(s[out.read + 1])) else {
            out.error = true;
            return out;
        };
        out.read += 2;
        out.bytes.push(hi << 4 | lo);
    }
    out
}

fn syntax_error(what: &str) -> crate::JsError {
    JsNativeError::syntax().with_message(what.to_owned()).into()
}

fn require_string(value: &JsValue, what: &str) -> JsResult<JsString> {
    value
        .as_string()
        .ok_or_else(|| JsNativeError::typ().with_message(format!("{what}: argument must be a string")).into())
}

/// `GetOptionsObject ( options )`.
fn options_object(value: &JsValue) -> JsResult<Option<JsObject>> {
    if value.is_undefined() {
        Ok(None)
    } else if let Some(object) = value.as_object() {
        Ok(Some(object))
    } else {
        Err(JsNativeError::typ().with_message("options must be an object or undefined").into())
    }
}

fn option_string(options: &Option<JsObject>, name: JsString, context: &mut Context) -> JsResult<Option<JsString>> {
    let Some(options) = options else { return Ok(None) };
    let value = options.get(name, context)?;
    if value.is_undefined() {
        return Ok(None);
    }
    value
        .as_string()
        .map(Some)
        .ok_or_else(|| JsNativeError::typ().with_message("option must be a string").into())
}

/// Returns `true` for `"base64url"`.
fn read_alphabet(options: &Option<JsObject>, context: &mut Context) -> JsResult<bool> {
    match option_string(options, js_string!("alphabet"), context)? {
        None => Ok(false),
        Some(s) if s == js_string!("base64") => Ok(false),
        Some(s) if s == js_string!("base64url") => Ok(true),
        Some(_) => Err(JsNativeError::typ().with_message("alphabet must be \"base64\" or \"base64url\"").into()),
    }
}

fn read_last_chunk(options: &Option<JsObject>, context: &mut Context) -> JsResult<LastChunk> {
    match option_string(options, js_string!("lastChunkHandling"), context)? {
        None => Ok(LastChunk::Loose),
        Some(s) if s == js_string!("loose") => Ok(LastChunk::Loose),
        Some(s) if s == js_string!("strict") => Ok(LastChunk::Strict),
        Some(s) if s == js_string!("stop-before-partial") => Ok(LastChunk::StopBeforePartial),
        Some(_) => Err(JsNativeError::typ()
            .with_message("lastChunkHandling must be \"loose\", \"strict\" or \"stop-before-partial\"")
            .into()),
    }
}

/// `ValidateUint8Array ( ta )`.
fn this_uint8(this: &JsValue) -> JsResult<JsObject<TypedArray>> {
    this.as_object()
        .and_then(|o| o.clone().downcast::<TypedArray>().ok())
        .filter(|o| o.borrow().data().kind() == TypedArrayKind::Uint8)
        .ok_or_else(|| JsNativeError::typ().with_message("`this` is not a Uint8Array").into())
}

/// The array's length in bytes, or a TypeError when it is out of bounds or detached.
fn live_length(ta: &JsObject<TypedArray>) -> JsResult<usize> {
    let array = ta.borrow();
    let buffer = array.data().viewed_array_buffer().as_buffer();
    let Some(bytes) = buffer.bytes(Ordering::SeqCst).filter(|b| !array.data().is_out_of_bounds(b.len())) else {
        return Err(JsNativeError::typ().with_message("typed array is outside the bounds of its inner buffer").into());
    };
    Ok(usize::try_from(array.data().array_length(bytes.len())).unwrap_or(usize::MAX))
}

/// `byte_offset..byte_offset + length` as a range, or a TypeError if it overflows or ends past the buffer.
fn window_range(byte_offset: u64, length: usize, buffer_length: usize) -> JsResult<std::ops::Range<usize>> {
    let start = usize::try_from(byte_offset).ok();
    let end = start.and_then(|start| start.checked_add(length));
    match (start, end) {
        (Some(start), Some(end)) if end <= buffer_length => Ok(start..end),
        _ => Err(JsNativeError::typ().with_message("typed array is outside the bounds of its inner buffer").into()),
    }
}

fn read_bytes(ta: &JsObject<TypedArray>) -> JsResult<Vec<u8>> {
    let length = live_length(ta)?;
    let array = ta.borrow();
    let buffer = array.data().viewed_array_buffer().as_buffer();
    let Some(bytes) = buffer.bytes(Ordering::SeqCst) else {
        return Err(JsNativeError::typ().with_message("typed array is detached").into());
    };
    let window = window_range(array.data().byte_offset(), length, bytes.len())?;
    let window = bytes.subslice(window);
    Ok(match window {
        SliceRef::Slice(s) => s.to_vec(),
        SliceRef::AtomicSlice(a) => a.iter().map(|b| b.load(Ordering::Relaxed)).collect(),
    })
}

/// `SetUint8ArrayBytes ( into, bytes )`.
fn write_bytes(ta: &JsObject<TypedArray>, bytes: &[u8]) -> JsResult<()> {
    let array = ta.borrow();
    let buffer_object = array.data().viewed_array_buffer();
    let mut buffer = buffer_object.as_buffer_mut();
    let Some(mut all) = buffer.bytes(Ordering::SeqCst) else {
        return Err(JsNativeError::typ().with_message("typed array is detached").into());
    };
    let window = window_range(array.data().byte_offset(), bytes.len(), all.len())?;
    match all.subslice_mut(window) {
        SliceRefMut::Slice(s) => s.copy_from_slice(bytes),
        SliceRefMut::AtomicSlice(a) => {
            for (cell, byte) in a.iter().zip(bytes) {
                cell.store(*byte, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

fn result_object(read: usize, written: usize, context: &mut Context) -> JsValue {
    ObjectInitializer::new(context)
        .property(js_string!("read"), read, Attribute::all())
        .property(js_string!("written"), written, Attribute::all())
        .build()
        .into()
}

fn new_uint8array(bytes: Vec<u8>, context: &mut Context) -> JsResult<JsValue> {
    Ok(JsUint8Array::from_iter(bytes, context)?.into())
}

/// `Uint8Array.fromBase64 ( string [ , options ] )`
pub(crate) fn from_base64_static(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let string = require_string(args.get_or_undefined(0), "Uint8Array.fromBase64")?;
    let options = options_object(args.get_or_undefined(1))?;
    let url = read_alphabet(&options, context)?;
    let mode = read_last_chunk(&options, context)?;
    let decoded = from_base64(&string.to_vec(), url, mode, usize::MAX);
    if decoded.error {
        return Err(syntax_error("Uint8Array.fromBase64: invalid base64 input"));
    }
    new_uint8array(decoded.bytes, context)
}

/// `Uint8Array.fromHex ( string )`
pub(crate) fn from_hex_static(_: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let string = require_string(args.get_or_undefined(0), "Uint8Array.fromHex")?;
    let decoded = from_hex(&string.to_vec(), usize::MAX);
    if decoded.error {
        return Err(syntax_error("Uint8Array.fromHex: invalid hex input"));
    }
    new_uint8array(decoded.bytes, context)
}

/// `Uint8Array.prototype.setFromBase64 ( string [ , options ] )`
pub(crate) fn set_from_base64(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let into = this_uint8(this)?;
    let string = require_string(args.get_or_undefined(0), "Uint8Array.prototype.setFromBase64")?;
    let options = options_object(args.get_or_undefined(1))?;
    let url = read_alphabet(&options, context)?;
    let mode = read_last_chunk(&options, context)?;
    let length = live_length(&into)?;
    let decoded = from_base64(&string.to_vec(), url, mode, length);
    write_bytes(&into, &decoded.bytes)?;
    if decoded.error {
        return Err(syntax_error("Uint8Array.prototype.setFromBase64: invalid base64 input"));
    }
    Ok(result_object(decoded.read, decoded.bytes.len(), context))
}

/// `Uint8Array.prototype.setFromHex ( string )`
pub(crate) fn set_from_hex(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let into = this_uint8(this)?;
    let string = require_string(args.get_or_undefined(0), "Uint8Array.prototype.setFromHex")?;
    let length = live_length(&into)?;
    let decoded = from_hex(&string.to_vec(), length);
    write_bytes(&into, &decoded.bytes)?;
    if decoded.error {
        return Err(syntax_error("Uint8Array.prototype.setFromHex: invalid hex input"));
    }
    Ok(result_object(decoded.read, decoded.bytes.len(), context))
}

/// `Uint8Array.prototype.toBase64 ( [ options ] )`
pub(crate) fn to_base64(this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let ta = this_uint8(this)?;
    let options = options_object(args.get_or_undefined(0))?;
    let url = read_alphabet(&options, context)?;
    let omit_padding = match &options {
        Some(options) => options.get(js_string!("omitPadding"), context)?.to_boolean(),
        None => false,
    };
    let bytes = read_bytes(&ta)?;
    let table = if url { ALPHABET_URL } else { ALPHABET };
    let mut out = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (u32::from(*b) << (16 - 8 * i)));
        let sextets = chunk.len() + 1;
        for i in 0..sextets {
            out.push(table[((n >> (18 - 6 * i)) & 63) as usize]);
        }
        if !omit_padding {
            out.extend(std::iter::repeat_n(b'=', 4 - sextets));
        }
    }
    Ok(JsString::from(out.iter().map(|&b| u16::from(b)).collect::<Vec<u16>>().as_slice()).into())
}

/// `Uint8Array.prototype.toHex ( )`
pub(crate) fn to_hex(this: &JsValue, _: &[JsValue], _: &mut Context) -> JsResult<JsValue> {
    let ta = this_uint8(this)?;
    let bytes = read_bytes(&ta)?;
    let digits = b"0123456789abcdef";
    let out: Vec<u16> = bytes
        .iter()
        .flat_map(|b| [u16::from(digits[usize::from(b >> 4)]), u16::from(digits[usize::from(b & 15)])])
        .collect();
    Ok(JsString::from(out.as_slice()).into())
}
