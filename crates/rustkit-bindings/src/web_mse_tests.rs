//! MediaSource, SourceBuffer, SourceBufferList and navigator.mediaCapabilities
//! (web_mse.js, MEDIA-AVF Milestone 2) before any element attaches a MediaSource.
//! Expected values are Chrome for Testing 148.0.7778.216's, from
//! `docs/diagnostics/2026-12-07/media_mse_cft148.json`
//! (`tools/parity_oracle/media_mse_log.mjs`), except where a test says RustKit answers
//! for what it decodes. Run by `cargo test -p rustkit-bindings --lib` (crate suite).

use super::*;
use serde_json::Value;

const RECEIPT: &str = include_str!("../../../docs/diagnostics/2026-12-07/media_mse_cft148.json");

fn chrome(path: &[&str]) -> Value {
    let mut v: Value = serde_json::from_str(RECEIPT).unwrap();
    v = v["cases"].clone();
    for p in path {
        v = v[*p].clone();
    }
    v
}

/// A page whose engine plays what AVFoundation would: every MP4 type with codecs.
fn bindings() -> DomBindings {
    let b = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    b.set_media_can_play(Some(Box::new(|mime: &str| {
        if mime.contains("mp4") {
            "probably"
        } else {
            ""
        }
    })));
    b
}

fn ev(bindings: &DomBindings, script: &str) -> String {
    match bindings.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        JsValue::Boolean(b) => b.to_string(),
        JsValue::Number(n) => {
            if n.is_nan() {
                "NaN".into()
            } else if n.fract() == 0.0 {
                format!("{}", n as i64)
            } else {
                n.to_string()
            }
        }
        JsValue::Null => "null".to_string(),
        JsValue::Undefined => "undefined".to_string(),
        other => panic!("{script} evaluated to {other:?}"),
    }
}

fn err(b: &DomBindings, script: &str) -> String {
    ev(b, &format!("(function () {{ try {{ {script}; return 'no throw'; }} catch (e) {{ return e.name; }} }})()"))
}

#[test]
fn the_interfaces_are_chromes() {
    let b = bindings();
    for pair in chrome(&["type", "interfaces"]).as_array().unwrap() {
        let name = pair[0].as_str().unwrap();
        assert_eq!(
            ev(&b, &format!("typeof {name}")),
            pair[1].as_str().unwrap(),
            "{name}"
        );
    }
    assert_eq!(
        ev(&b, "typeof navigator.mediaCapabilities"),
        chrome(&["type", "mediaCapabilities"]).as_str().unwrap()
    );
    assert_eq!(
        ev(
            &b,
            "navigator.mediaCapabilities instanceof MediaCapabilities"
        ),
        "true"
    );
    assert_eq!(err(&b, "new SourceBuffer()"), "TypeError");
    assert_eq!(err(&b, "new SourceBufferList()"), "TypeError");
    assert_eq!(err(&b, "MediaSource()"), "TypeError");
    assert_eq!(ev(&b, "new MediaSource() instanceof EventTarget"), "true");
    assert_eq!(
        ev(&b, "Object.prototype.toString.call(new MediaSource())"),
        "[object MediaSource]"
    );
    // Chrome says true; RustKit has no MediaSource in workers, so it says false and
    // pages keep the main-thread path.
    assert_eq!(
        chrome(&["type", "canConstructInDedicatedWorker"]),
        Value::Bool(true)
    );
    assert_eq!(ev(&b, "MediaSource.canConstructInDedicatedWorker"), "false");
}

#[test]
fn a_closed_media_source_is_chromes() {
    let b = bindings();
    let before = chrome(&["open", "before"]);
    b.evaluate("var ms = new MediaSource();").unwrap();
    assert_eq!(
        ev(&b, "ms.readyState"),
        before["readyState"].as_str().unwrap()
    );
    assert_eq!(ev(&b, "ms.duration"), before["duration"].as_str().unwrap());
    assert_eq!(
        ev(&b, "ms.sourceBuffers.length"),
        before["sourceBuffers"].to_string()
    );
    assert_eq!(
        ev(
            &b,
            "ms.activeSourceBuffers.length + ',' + (ms.sourceBuffers instanceof SourceBufferList)"
        ),
        "0,true"
    );
    assert_eq!(
        err(
            &b,
            "ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"')"
        ),
        chrome(&["open", "closedAdd"]).as_str().unwrap()
    );
    assert_eq!(err(&b, "ms.endOfStream()"), "InvalidStateError");
    assert_eq!(err(&b, "ms.duration = 5"), "InvalidStateError");
    assert_eq!(
        err(&b, "ms.setLiveSeekableRange(0, 1)"),
        "InvalidStateError"
    );
    assert_eq!(
        ev(
            &b,
            "ms.onsourceopen === null && ms.onsourceended === null && ms.onsourceclose === null"
        ),
        "true"
    );
}

/// Chrome checks the type before the state: these throw the same while closed as the
/// receipt's open MediaSource does.
#[test]
fn add_source_buffer_checks_the_type_first() {
    let b = bindings();
    let x = chrome(&["exceptions"]);
    b.evaluate("var ms = new MediaSource();").unwrap();
    assert_eq!(
        err(&b, "ms.addSourceBuffer('')"),
        x["empty"].as_str().unwrap()
    );
    assert_eq!(
        err(&b, "ms.addSourceBuffer('video/mp4; codecs=\"bogus\"')"),
        x["bogus"].as_str().unwrap()
    );
    assert_eq!(
        err(&b, "ms.addSourceBuffer('video/mp4')"),
        x["no_codecs"].as_str().unwrap()
    );
    assert_eq!(
        err(&b, "ms.duration = -1"),
        x["duration_negative"].as_str().unwrap()
    );
    assert_eq!(err(&b, "ms.addSourceBuffer()"), "TypeError");
}

/// MediaSource.isTypeSupported says yes only to what RustKit demuxes and decodes:
/// fragmented MP4 with H.264 and AAC, and HEVC when the engine's decoder plays it.
/// Where Chrome agrees, the answer is Chrome's; Chrome's yes to VP9, AV1, Opus and
/// WebM is a no here, so players pick H.264.
#[test]
fn is_type_supported_answers_for_what_rustkit_decodes() {
    let b = bindings();
    let types = chrome(&["type", "types"]);
    let ours = |t: &str| {
        let t = t.to_ascii_lowercase();
        (t.starts_with("video/mp4") || t.starts_with("audio/mp4"))
            && ["avc1", "mp4a.40.2", "mp4a.40.5", "hvc1", "hev1"]
                .iter()
                .any(|c| t.contains(c))
            && !t.contains("bogus")
    };
    for (t, answers) in types.as_object().unwrap() {
        let chrome_says = answers["isTypeSupported"].as_bool().unwrap();
        let want = chrome_says && ours(t);
        let js = serde_json::to_string(t).unwrap();
        assert_eq!(
            ev(&b, &format!("MediaSource.isTypeSupported({js})")),
            want.to_string(),
            "{t}"
        );
    }
    assert_eq!(err(&b, "MediaSource.isTypeSupported()"), "TypeError");
    // Without a media backend nothing decodes, so nothing is supported.
    let bare = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    assert_eq!(
        ev(
            &bare,
            "MediaSource.isTypeSupported('video/mp4; codecs=\"avc1.42E01E\"')"
        ),
        "false"
    );
}

#[test]
fn decoding_info_answers_from_the_same_table() {
    let b = bindings();
    b.evaluate(
        "var got = [];
         function ask(c) { navigator.mediaCapabilities.decodingInfo(c).then(
             function (r) { got.push([c.type, (c.video || c.audio).contentType, r.supported, r.smooth, r.powerEfficient, typeof r.configuration === 'object'].join('|')); },
             function (e) { got.push('rejected ' + e.name); }); }
         ask({ type: 'media-source', video: { contentType: 'video/mp4; codecs=\"avc1.4d401f\"', width: 1920, height: 1080, bitrate: 2000000, framerate: 30 } });
         ask({ type: 'media-source', video: { contentType: 'video/mp4; codecs=\"bogus\"', width: 640, height: 360, bitrate: 2000000, framerate: 30 } });
         ask({ type: 'media-source', audio: { contentType: 'audio/mp4; codecs=\"mp4a.40.2\"', channels: '2', bitrate: 128000, samplerate: 44100 } });
         ask({ type: 'file', video: { contentType: 'video/mp4; codecs=\"avc1.42E01E\"', width: 640, height: 360, bitrate: 2000000, framerate: 30 } });
         ask({ type: 'media-source' });",
    )
    .unwrap();
    let caps = chrome(&["type", "decodingInfo"]);
    let row = |i: usize| {
        let c = &caps[i];
        format!(
            "{}|{}|{}|{}|{}|true",
            c["type"].as_str().unwrap(),
            c["contentType"].as_str().unwrap(),
            c["supported"],
            c["smooth"],
            c["powerEfficient"]
        )
    };
    let want = [
        row(0),
        row(4),
        row(5),
        row(7),
        format!(
            "rejected {}",
            chrome(&["type", "decodingInfo_no_stream"])
                .as_str()
                .unwrap()
        ),
    ];
    assert_eq!(ev(&b, "got.join('\\n')"), want.join("\n"));
}

// ---- SourceBuffer appends, removes and abort over rustkit_media::mse, on a MediaSource
// the engine opened (`__rk.mseOpen`, what the element attach calls). The logs are the
// oracle's Rig lines with the element's (`v:`) and the step marks (`<…>`) left out.

/// A fixture's bytes (`fixtures/media/mse`).
fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/../../fixtures/media/mse/{path}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn host(b: &DomBindings, script: &str) {
    b.runtime.borrow_mut().evaluate_with_host(script).unwrap();
}

/// Puts `bytes` in the page as `__bytes[name]`, a Uint8Array.
fn give(b: &DomBindings, name: &str, bytes: Vec<u8>) {
    const KEY: u64 = 0x5e_9e47;
    b.runtime.borrow_mut().stash_bytes(KEY, bytes);
    host(b, &format!("(globalThis.__bytes = globalThis.__bytes || {{}})['{name}'] = new Uint8Array(__rk.takeBytes({KEY}));"));
}

/// The oracle's Rig without the element: an open MediaSource with every event logged.
fn rig(types: &[&str]) -> DomBindings {
    let b = bindings();
    b.evaluate(
        "var log = [];
         function ranges(r) { var o = []; for (var i = 0; i < r.length; i++) o.push([+r.start(i).toFixed(4), +r.end(i).toFixed(4)]); return o; }
         function dur(d) { return Number.isFinite(d) ? +d.toFixed(4) : String(d); }
         var ms = new MediaSource(), sbs = [];
         ['sourceopen', 'sourceended', 'sourceclose'].forEach(function (e) {
             ms.addEventListener(e, function () { log.push('ms:' + e + ':' + ms.readyState + ':d' + dur(ms.duration)); });
         });
         ['addsourcebuffer', 'removesourcebuffer'].forEach(function (e) {
             ms.sourceBuffers.addEventListener(e, function () { log.push('list:' + e + ':' + ms.sourceBuffers.length); });
         });
         function add(type) {
             var sb = ms.addSourceBuffer(type), i = sbs.length;
             sbs.push(sb);
             ['updatestart', 'update', 'updateend', 'error', 'abort'].forEach(function (e) {
                 sb.addEventListener(e, function () { log.push('sb' + i + ':' + e + ':u' + (+sb.updating) + ':' + JSON.stringify(ranges(sb.buffered))); });
             });
         }
         function append(i, name) { sbs[i].appendBuffer(__bytes[name]); log.push('sync:updating=' + (+sbs[i].updating)); }",
    )
    .unwrap();
    host(&b, "__rk.mseOpen(ms);");
    b.run_timers(0, 1_000).unwrap();
    for t in types {
        b.evaluate(&format!("add('{t}')")).unwrap();
    }
    b.run_timers(0, 1_000).unwrap();
    b
}

const AV: &str = "video/mp4; codecs=\"avc1.42C00A, mp4a.40.2\"";

/// Appends the fixture `path` to buffer `i` and runs the tasks it queued.
fn append(b: &DomBindings, i: usize, path: &str) {
    give(b, path, fixture(path));
    b.evaluate(&format!("append({i}, '{path}')")).unwrap();
    b.run_timers(0, 1_000).unwrap();
}

fn log(b: &DomBindings) -> Vec<String> {
    serde_json::from_str(&ev(b, "JSON.stringify(log)")).unwrap()
}

/// Chrome's log for `case` without the element's lines and the step marks.
fn chrome_log(log: &Value) -> Vec<String> {
    log.as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap().to_string())
        .filter(|l| !l.starts_with("v:") && !l.starts_with('<'))
        .collect()
}

#[test]
fn appends_fire_chromes_events_and_buffered_grows_by_segment() {
    let b = rig(&[AV]);
    for p in ["av/init.mp4", "av/seg1.m4s", "av/seg2.m4s"] {
        append(&b, 0, p);
    }
    // As the oracle: segment 3, then a second append while it is updating.
    give(&b, "s3", fixture("av/seg3.m4s"));
    let busy = ev(
        &b,
        "sbs[0].appendBuffer(__bytes.s3); (function () { try { sbs[0].appendBuffer(new Uint8Array(4)); return 'no throw'; } catch (e) { return e.name; } })()",
    );
    b.run_timers(0, 1_000).unwrap();
    assert_eq!(log(&b), chrome_log(&chrome(&["append", "log"])));
    assert_eq!(
        busy,
        chrome(&["append", "append_while_updating"])
            .as_str()
            .unwrap()
    );
    assert_eq!(
        ev(&b, "sbs[0].mode"),
        chrome(&["append", "mode"]).as_str().unwrap()
    );
    // After the init segment, the stream's duration (no mehd: Infinity).
    assert_eq!(ev(&b, "String(ms.duration)"), "Infinity");
}

#[test]
fn two_buffers_each_buffer_their_own_track() {
    let b = rig(&[
        "video/mp4; codecs=\"avc1.42C00A\"",
        "audio/mp4; codecs=\"mp4a.40.2\"",
    ]);
    append(&b, 0, "v64/init.mp4");
    append(&b, 1, "a/init.mp4");
    append(&b, 0, "v64/seg1.m4s");
    append(&b, 0, "v64/seg2.m4s");
    append(&b, 1, "a/seg1.m4s");
    assert_eq!(log(&b), chrome_log(&chrome(&["split", "log"])));
}

#[test]
fn a_skipped_segment_leaves_a_gap() {
    let b = rig(&[AV]);
    for p in ["av/init.mp4", "av/seg1.m4s", "av/seg3.m4s"] {
        append(&b, 0, p);
    }
    assert_eq!(log(&b), chrome_log(&chrome(&["gap", "log"])));
}

#[test]
fn timestamp_offset_moves_the_segment() {
    let b = rig(&[AV]);
    append(&b, 0, "av/init.mp4");
    b.evaluate("sbs[0].timestampOffset = 10").unwrap();
    append(&b, 0, "av/seg1.m4s");
    assert_eq!(log(&b), chrome_log(&chrome(&["offset", "log"])));
    assert_eq!(
        ev(&b, "sbs[0].timestampOffset"),
        chrome(&["offset", "timestampOffset"]).to_string()
    );
}

#[test]
fn remove_snaps_to_frames_and_keyframes() {
    let b = rig(&[AV]);
    for p in ["av/init.mp4", "av/seg1.m4s", "av/seg2.m4s", "av/seg3.m4s"] {
        append(&b, 0, p);
    }
    b.evaluate("sbs[0].remove(0.5, 1.5); log.push('sync:updating=' + (+sbs[0].updating));")
        .unwrap();
    b.run_timers(0, 1_000).unwrap();
    assert_eq!(log(&b), chrome_log(&chrome(&["remove", "log"])));
    assert_eq!(
        err(&b, "sbs[0].remove(2, 1)"),
        chrome(&["remove", "remove_end_before_start"])
            .as_str()
            .unwrap()
    );
}

#[test]
fn a_corrupt_segment_errors_and_ends_the_stream() {
    let b = rig(&[AV]);
    append(&b, 0, "av/init.mp4");
    // The oracle's corruption: bytes 8..64 of segment 1 set to 0xff.
    let mut bad = fixture("av/seg1.m4s");
    bad[8..64].fill(0xff);
    give(&b, "bad", bad);
    b.evaluate("append(0, 'bad')").unwrap();
    b.run_timers(0, 1_000).unwrap();
    assert_eq!(log(&b), chrome_log(&chrome(&["error", "log"])));
    assert_eq!(ev(&b, "ms.readyState"), "ended");
    assert_eq!(
        err(&b, "sbs[0].appendBuffer(__bytes.bad)"),
        chrome(&["error", "append_after_error"]).as_str().unwrap()
    );
}

/// MSE §2.4.6 duration change: a duration below the highest buffered presentation
/// timestamp throws InvalidStateError and keeps the old one (Chrome 148 case
/// duration_below: the av fixture's two segments end at 2.0201, the last audio frame
/// starts just under 2.0).
#[test]
fn a_duration_below_the_buffered_frames_throws() {
    let b = rig(&[AV]);
    for p in ["av/init.mp4", "av/seg1.m4s", "av/seg2.m4s"] {
        append(&b, 0, p);
    }
    let want = chrome(&["duration_below", "tries"]);
    for t in want.as_array().unwrap() {
        let set = t["set"].as_f64().unwrap();
        let got = err(&b, &format!("ms.duration = {set}"));
        let expected = match t["got"].as_str().unwrap() {
            "ok" => "no throw",
            name => name,
        };
        assert_eq!(got, expected, "duration = {set}");
        let duration = ev(&b, "String(+ms.duration.toFixed(4))");
        // The receipt's JSON writes the init segment's Infinity as null.
        let want_duration = match &t["duration"] {
            Value::Null => "Infinity".to_string(),
            v => v.to_string(),
        };
        assert_eq!(duration, want_duration, "duration after {set}");
    }
}

#[test]
fn abort_cancels_the_append_and_resets_the_window() {
    let b = rig(&[AV]);
    append(&b, 0, "av/init.mp4");
    give(&b, "s1", fixture("av/seg1.m4s"));
    b.evaluate("sbs[0].appendBuffer(__bytes.s1); sbs[0].abort(); log.push('sync:updating=' + (+sbs[0].updating));")
        .unwrap();
    b.run_timers(0, 1_000).unwrap();
    assert_eq!(ev(&b, "JSON.stringify(ranges(sbs[0].buffered))"), "[]");
    append(&b, 0, "av/seg1.m4s");
    assert_eq!(log(&b), chrome_log(&chrome(&["abort", "log"])));
    assert_eq!(err(&b, "sbs[0].abort()"), "no throw");
    b.evaluate("sbs[0].appendWindowStart = 0.5; sbs[0].abort();")
        .unwrap();
    assert_eq!(
        ev(&b, "sbs[0].appendWindowStart"),
        chrome(&["abort", "window_after_abort"]).to_string()
    );
}

#[test]
fn end_of_stream_runs_buffered_to_the_highest_end_and_an_append_reopens() {
    let b = rig(&[AV]);
    for p in [
        "av/init.mp4",
        "av/seg1.m4s",
        "av/seg2.m4s",
        "av/seg3.m4s",
        "av/seg4.m4s",
        "av/seg5.m4s",
    ] {
        append(&b, 0, p);
    }
    b.evaluate("ms.endOfStream()").unwrap();
    b.run_timers(0, 1_000).unwrap();
    let ended = chrome(&["end", "after_end_of_stream"]);
    assert_eq!(
        ev(&b, "JSON.stringify([ranges(sbs[0].buffered)])"),
        ended["sb"].to_string()
    );
    assert_eq!(ev(&b, "dur(ms.duration)"), ended["ms_duration"].to_string());
    assert_eq!(
        ev(&b, "(function () { try { sbs[0].appendBuffer(new Uint8Array(4)); return 'ok:' + ms.readyState; } catch (e) { return e.name; } })()"),
        chrome(&["end", "append_after_ended"]).as_str().unwrap()
    );
    b.run_timers(0, 1_000).unwrap();
    assert_eq!(log(&b), chrome_log(&chrome(&["end", "log"])));
}

/// A MediaSource script lets go of takes its coded frames with it: the store frees a
/// MediaSource's buffers when its native handle is collected (50 MediaSources, each
/// holding segment 1's frames).
#[test]
fn collected_media_sources_free_their_coded_frames() {
    let b = bindings();
    give(&b, "init", fixture("av/init.mp4"));
    give(&b, "seg", fixture("av/seg1.m4s"));
    host(&b, "globalThis.__made = []; for (var i = 0; i < 50; i++) { var m = new MediaSource(); __rk.mseOpen(m); __made.push(m); }");
    b.run_timers(0, 10_000).unwrap();
    b.evaluate(&format!("var __sbs = __made.map(function (m) {{ return m.addSourceBuffer('{}'); }}); __sbs.forEach(function (sb) {{ sb.appendBuffer(__bytes.init); }});", AV)).unwrap();
    b.run_timers(0, 10_000).unwrap();
    b.evaluate("__sbs.forEach(function (sb) { sb.appendBuffer(__bytes.seg); });")
        .unwrap();
    b.run_timers(0, 10_000).unwrap();
    assert_eq!(
        ev(
            &b,
            "__sbs.map(function (sb) { return sb.buffered.length; }).join('')"
        ),
        "1".repeat(50)
    );
    let (bytes, live) = b.media.borrow().mse_held();
    assert_eq!(live, 50);
    assert!(bytes > 50 * 1_000, "segment 1's frames held: {bytes}");

    b.evaluate("__made = null; __sbs = null;").unwrap();
    rustkit_js::gc_collect_live_bytes();
    // Collected handles are released at the runtime's next entry.
    b.evaluate("0").unwrap();
    assert_eq!(b.media.borrow().mse_held(), (0, 0));
}

/// Chrome 148's quota (receipt case `quota`, paused at 0): the append after 1425 throws
/// QuotaExceededError synchronously and leaves the buffer as it was.
#[test]
fn a_full_buffer_throws_quota_exceeded() {
    let b = rig(&[AV]);
    append(&b, 0, "av/init.mp4");
    for n in 1..=4 {
        give(&b, &format!("s{n}"), fixture(&format!("av/seg{n}.m4s")));
    }
    b.evaluate("var __n = 0, __thrown = null;").unwrap();
    let q = chrome(&["quota", "full"]);
    while ev(&b, "String(__thrown)") == "null" {
        b.evaluate(
            "try { sbs[0].appendBuffer(__bytes['s' + (__n % 4 + 1)]); __n++; } catch (e) { __thrown = e.name; }
             if (!__thrown && __n % 4 === 0) sbs[0].addEventListener('updateend', function () { sbs[0].timestampOffset += 4; }, { once: true });",
        )
        .unwrap();
        b.run_timers(0, 1_000).unwrap();
        assert!(ev(&b, "__n") != "5000", "never full");
    }
    assert_eq!(ev(&b, "__thrown"), q["thrown"].as_str().unwrap());
    assert_eq!(ev(&b, "__n"), q["appends"].to_string());
    assert_eq!(ev(&b, "sbs[0].updating"), "false");
    assert_eq!(
        ev(&b, "JSON.stringify(ranges(sbs[0].buffered))"),
        q["buffered"].to_string()
    );
}

/// Chrome 148's sequence mode through the bindings (receipt case `sequence`): the log,
/// timestampOffset after each append, and the mode setter's checks.
#[test]
fn sequence_mode_is_chromes() {
    let b = rig(&[AV]);
    let q = chrome(&["sequence"]);
    b.evaluate("var errs = {}; sbs[0].mode = 'sequence'; errs.mode_after_set = sbs[0].mode; sbs[0].mode = 'bogus'; errs.mode_after_bogus = sbs[0].mode;")
        .unwrap();
    append(&b, 0, "av/init.mp4");
    for n in [3, 1, 4] {
        append(&b, 0, &format!("av/seg{n}.m4s"));
    }
    b.evaluate("sbs[0].timestampOffset = 10").unwrap();
    append(&b, 0, "av/seg2.m4s");
    give(&b, "s1", fixture("av/seg1.m4s"));
    b.evaluate(
        "sbs[0].appendBuffer(__bytes.s1);
         try { sbs[0].mode = 'segments'; errs.mode_while_updating = 'ok'; } catch (e) { errs.mode_while_updating = e.name; }",
    )
    .unwrap();
    b.run_timers(0, 1_000).unwrap();
    b.evaluate("sbs[0].mode = 'segments'; errs.mode_back = sbs[0].mode;")
        .unwrap();
    assert_eq!(log(&b), chrome_log(&q["log"]));
    let errs: Value = serde_json::from_str(&ev(&b, "JSON.stringify(errs)")).unwrap();
    assert_eq!(errs, q["errs"]);
    assert_eq!(
        ev(&b, "+sbs[0].timestampOffset.toFixed(4)"),
        q["final_offset"].to_string()
    );
}

/// Chrome 148's changeType (receipt case `change_type`): its checks, then a 64x48 to
/// 128x96 switch mid-stream buffering on.
#[test]
fn change_type_is_chromes() {
    let v = "video/mp4; codecs=\"avc1.42C00A\"";
    let b = rig(&[v]);
    let q = chrome(&["change_type"]);
    b.evaluate(&format!(
        "var V = '{v}', errs = {{}};
         function t(f) {{ try {{ f(); return 'ok'; }} catch (e) {{ return e.name; }} }}
         errs.empty = t(function () {{ sbs[0].changeType(''); }});
         errs.bogus = t(function () {{ sbs[0].changeType('video/x-bogus'); }});
         errs.no_args = t(function () {{ sbs[0].changeType(); }});"
    ))
    .unwrap();
    append(&b, 0, "v64/init.mp4");
    append(&b, 0, "v64/seg1.m4s");
    give(&b, "s2", fixture("v64/seg2.m4s"));
    b.evaluate("sbs[0].appendBuffer(__bytes.s2); errs.while_updating = t(function () { sbs[0].changeType(V); });").unwrap();
    b.run_timers(0, 1_000).unwrap();
    b.evaluate(
        "errs.same = t(function () { sbs[0].changeType(V); });
         errs.mode_after = sbs[0].mode;
         errs.audio_type = t(function () { sbs[0].changeType('audio/mp4; codecs=\"mp4a.40.2\"'); });
         sbs[0].changeType(V);",
    )
    .unwrap();
    append(&b, 0, "v128/init.mp4");
    append(&b, 0, "v128/seg3.m4s");
    assert_eq!(log(&b), chrome_log(&q["log"]));
    let errs: Value = serde_json::from_str(&ev(&b, "JSON.stringify(errs)")).unwrap();
    assert_eq!(errs, q["errs"]);
    assert_eq!(
        ev(&b, "JSON.stringify([ranges(sbs[0].buffered)])"),
        q["state"]["sb"].to_string()
    );
}
