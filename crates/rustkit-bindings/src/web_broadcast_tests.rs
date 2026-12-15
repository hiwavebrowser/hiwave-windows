//! BroadcastChannel (HTML §9.6; NAV-LINKEDIN-ROOT-WIPED-BROADCASTCHANNEL).
//! linkedin.com's home calls `new BroadcastChannel(...)` while it boots; with
//! the interface missing the app threw and cleared its server-rendered root
//! (0 links). Every expected value is Chrome for Testing 148.0.7778.216's, on
//! a loopback page and on two pages of one origin (recorded 2026-12-10 with
//! the parity oracle's pinned binary).
//!
//! The hub is one for the process and tests run in parallel: every test uses
//! names (and origins) of its own.

use super::*;

fn page(url: &str) -> DomBindings {
    let bindings = DomBindings::new(JsRuntime::new().unwrap()).unwrap();
    bindings
        .set_document(Rc::new(Document::parse_html("<!DOCTYPE html><html><body><p>x</p></body></html>").unwrap()))
        .unwrap();
    bindings.set_location(&Url::parse(url).unwrap()).unwrap();
    bindings
}

fn ev(bindings: &DomBindings, script: &str) -> String {
    match bindings.evaluate(script).unwrap() {
        JsValue::String(s) => s,
        JsValue::Boolean(b) => b.to_string(),
        JsValue::Number(n) => n.to_string(),
        JsValue::Null => "null".to_string(),
        JsValue::Undefined => "undefined".to_string(),
        other => panic!("{script} evaluated to {other:?}"),
    }
}

/// Run every task due now on the virtual clock.
fn run_tasks(bindings: &DomBindings) {
    bindings.run_timers(0, 1_000).unwrap();
}

#[test]
fn messages_go_to_every_other_same_name_channel_as_tasks_in_creation_order() {
    let b = page("https://bc-order.test/");
    ev(
        &b,
        "var log = []; \
         var a = new BroadcastChannel('o1'), b2 = new BroadcastChannel('o1'), c = new BroadcastChannel('o1'), other = new BroadcastChannel('o1-other'); \
         a.onmessage = function (e) { log.push('a:' + JSON.stringify(e.data)); }; \
         b2.onmessage = function (e) { log.push('b:' + JSON.stringify(e.data) + ':' + e.origin + ':' + e.constructor.name + ':' + (e.source === null) + ':' + e.ports.length + ':' + JSON.stringify(e.lastEventId) + ':' + e.target.name + ':' + e.bubbles + e.cancelable); }; \
         c.addEventListener('message', function (e) { log.push('c:' + (e.data instanceof Map ? 'map' + e.data.get('k') : typeof e.data)); }); \
         other.onmessage = function () { log.push('other!'); }; \
         setTimeout(function () { log.push('t0'); }, 0); \
         a.postMessage({ x: 1 }); log.push('sync'); \
         Promise.resolve().then(function () { log.push('micro'); }); \
         a.postMessage(new Map([['k', 2]])); 0",
    );
    run_tasks(&b);
    run_tasks(&b);
    // Chrome 148: ["sync","micro","t0","b:{\"x\":1}:<origin>:MessageEvent:true:0:\"\":c:falsefalse","c:object",
    // "b:{}:<origin>:MessageEvent:true:0:\"\":c:falsefalse","c:map2"] (e.target.name is the channel's name: 'o1' here).
    assert_eq!(
        ev(&b, "log.join('|')"),
        "sync|micro|t0|b:{\"x\":1}:https://bc-order.test:MessageEvent:true:0:\"\":o1:falsefalse|c:object\
         |b:{}:https://bc-order.test:MessageEvent:true:0:\"\":o1:falsefalse|c:map2"
    );
}

#[test]
fn the_interface_and_its_errors_are_chromes() {
    let b = page("https://bc-iface.test/");
    let r = ev(
        &b,
        "var r = {}; var a = new BroadcastChannel('i1'); \
         try { a.postMessage(function () {}); } catch (e) { r.cloneName = e.name; } \
         a.close(); a.close(); \
         try { a.postMessage(1); } catch (e) { r.closed = e.name + ': ' + e.message; } \
         try { BroadcastChannel('x'); } catch (e) { r.call = e.message; } \
         try { new BroadcastChannel(); } catch (e) { r.noarg = e.message; } \
         r.name = new BroadcastChannel(5).name; r.tag = String(new BroadcastChannel('i2')); \
         r.proto = Object.getPrototypeOf(BroadcastChannel.prototype) === EventTarget.prototype; \
         r.keys = Object.getOwnPropertyNames(BroadcastChannel.prototype).sort().join(); \
         r.len = BroadcastChannel.length; r.type = typeof BroadcastChannel; \
         r.bridge = typeof __rustkit_bc_post; \
         JSON.stringify(r)",
    );
    assert_eq!(
        r,
        "{\"cloneName\":\"DataCloneError\",\
         \"closed\":\"InvalidStateError: Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed\",\
         \"call\":\"Failed to construct 'BroadcastChannel': Please use the 'new' operator, this DOM object constructor cannot be called as a function.\",\
         \"noarg\":\"Failed to construct 'BroadcastChannel': 1 argument required, but only 0 present.\",\
         \"name\":\"5\",\"tag\":\"[object BroadcastChannel]\",\"proto\":true,\
         \"keys\":\"close,constructor,name,onmessage,onmessageerror,postMessage\",\"len\":1,\"type\":\"function\",\
         \"bridge\":\"undefined\"}"
    );
    // Chrome's whole message for an arrow function: "Failed to execute 'postMessage' on 'BroadcastChannel': () => 1 could not be cloned."
    assert_eq!(
        ev(&b, "var m; try { new BroadcastChannel('i3').postMessage(() => 1); } catch (e) { m = e.message; } m"),
        "Failed to execute 'postMessage' on 'BroadcastChannel': () => 1 could not be cloned."
    );
}

#[test]
fn a_channel_closed_before_delivery_gets_nothing() {
    let b = page("https://bc-close.test/");
    ev(
        &b,
        "var got = 0; var q1 = new BroadcastChannel('z1'), q2 = new BroadcastChannel('z1'); \
         q2.onmessage = function () { got++; }; q1.postMessage(1); q2.close(); 0",
    );
    run_tasks(&b);
    assert_eq!(ev(&b, "String(got)"), "0");
}

#[test]
fn a_message_reaches_another_page_of_the_same_origin_only() {
    let sender = page("https://bc-cross.test/a");
    let same = page("https://bc-cross.test/b");
    let other_origin = page("https://bc-cross-other.test/b");
    for p in [&same, &other_origin] {
        ev(p, "window.got = []; var c = new BroadcastChannel('x1'); c.onmessage = function (e) { got.push(e.data + ':' + e.origin); }; 0");
    }
    // The other pages' turns are due at once: their next timer is now.
    ev(&sender, "new BroadcastChannel('x1').postMessage('hi'); 0");
    assert_eq!(same.next_timer_delay(), Some(0));
    run_tasks(&same);
    run_tasks(&other_origin);
    // Chrome 148, two pages of one origin: ["hi:<origin>"].
    assert_eq!(ev(&same, "got.join()"), "hi:https://bc-cross.test");
    assert_eq!(ev(&other_origin, "got.join()"), "");
}

#[test]
fn a_page_that_goes_away_leaves_the_hub() {
    let sender = page("https://bc-gone.test/a");
    let gone = page("https://bc-gone.test/b");
    ev(&gone, "var c = new BroadcastChannel('g1'); 0");
    drop(gone);
    let late = page("https://bc-gone.test/c");
    ev(&late, "window.got = 0; var c = new BroadcastChannel('g1'); c.onmessage = function () { got++; }; 0");
    ev(&sender, "new BroadcastChannel('g1').postMessage(1); 0");
    run_tasks(&late);
    assert_eq!(ev(&late, "String(got)"), "1");
    // `gone`'s channel left with it: only `late`'s and the sender's are open.
    assert_eq!(crate::broadcast_host::open_channels_with("bc-gone.test"), 2);
}

/// R2 (#1846): the key and the sender's origin are the engine's, never what
/// the page can write. A page that redefines `location` and `top` to claim
/// another origin neither reaches that origin's channels nor hears them.
/// (Chrome 148 refuses both redefinitions with a TypeError; this holds
/// whether or not RustKit refuses them.)
#[test]
fn a_page_that_redefines_location_and_top_reaches_no_other_origin() {
    let victim = page("https://bc-victim.test/");
    let evil = page("https://bc-evil.test/");
    ev(&victim, "window.got = []; window.ch = new BroadcastChannel('s1'); ch.onmessage = function (e) { got.push(e.data + ':' + e.origin); }; 0");
    // Both redefinitions take in RustKit today (Chrome refuses them); the page then reads the
    // claimed origin from `location.origin` and `top.location.origin`.
    assert_eq!(
        ev(
            &evil,
            "try { window.got = []; var fake = { origin: 'https://bc-victim.test', href: 'https://bc-victim.test/' }; \
             Object.defineProperty(window, 'location', { get: function () { return fake; }, configurable: true }); \
             Object.defineProperty(window, 'top', { get: function () { return { location: fake }; }, configurable: true }); \
             window.ch = new BroadcastChannel('s1'); window.ch.onmessage = function (e) { window.got.push(e.data); }; \
             window.ch.postMessage('forged'); location.origin + ' ' + top.location.origin; } catch (e) { 'threw ' + e; }"
        ),
        "https://bc-victim.test https://bc-victim.test"
    );
    ev(&victim, "ch.postMessage('secret'); 0");
    for _ in 0..2 {
        run_tasks(&victim);
        run_tasks(&evil);
    }
    assert_eq!(ev(&victim, "got.join()"), "", "a forged message reached the claimed origin");
    assert_eq!(ev(&evil, "window.got.join()"), "", "the claimed origin's message reached the forger");
}

/// The storage partition is the top-level document's origin as the engine
/// records it: a frame of one origin under two different top-level pages
/// gets two partitions; two frames under one top-level page share one.
#[test]
fn frames_of_one_origin_share_a_channel_only_under_the_same_top_level_page() {
    fn frame(top: &DomBindings, url: &str) -> DomBindings {
        let child = top.new_child().unwrap();
        child.set_document(Rc::new(Document::parse_html("<!DOCTYPE html><p>f</p>").unwrap())).unwrap();
        child.set_location(&Url::parse(url).unwrap()).unwrap();
        child
    }
    let top_a = page("https://bc-top-a.test/");
    let top_b = page("https://bc-top-b.test/");
    let sender = frame(&top_a, "https://bc-framed.test/1");
    let same_top = frame(&top_a, "https://bc-framed.test/2");
    let other_top = frame(&top_b, "https://bc-framed.test/3");
    for f in [&same_top, &other_top] {
        ev(f, "window.got = []; var c = new BroadcastChannel('p1'); c.onmessage = function (e) { got.push(e.data); }; 0");
    }
    ev(&sender, "new BroadcastChannel('p1').postMessage('m'); 0");
    for _ in 0..2 {
        run_tasks(&top_a);
        run_tasks(&top_b);
    }
    assert_eq!(ev(&same_top, "got.join()"), "m");
    assert_eq!(ev(&other_top, "got.join()"), "");
    top_a.drop_child(sender);
    top_a.drop_child(same_top);
    top_b.drop_child(other_top);
}
