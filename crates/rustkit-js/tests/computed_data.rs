//! Computed stores, indexed reads and captured bindings in hot loops.
use rustkit_js::{JsRuntime, JsValue};

fn check(source: &str, expected: &str) {
    let mut runtime = JsRuntime::new().unwrap();
    match runtime.evaluate_script(source).unwrap() {
        JsValue::String(actual) => assert_eq!(actual, expected),
        value => panic!("{value:?}"),
    }
}

#[test]
fn computed_writes_follow_the_current_descriptor_and_receiver() {
    check(
        r#"
        function put(o, k, v) { 'use strict'; o[k] = v; }
        var a = {x:0}, log = [];
        for (let i = 0; i < 1000; i++) put(a, 'x', i);
        log.push(a.x);
        Object.defineProperty(a, 'x', {set(v){log.push('own'+v)}});
        put(a, 'x', 1);
        delete a.x;
        Object.setPrototypeOf(a, {set x(v){log.push('proto'+v)}});
        put(a, 'x', 2);
        var b = Object.preventExtensions({x:0});
        put(b, 'x', 3);
        log.push(b.x);
        Object.freeze(b);
        try { put(b, 'x', 4) } catch(e) { log.push(e.name) }
        var proxy = new Proxy({x:0}, {set(t,k,v){log.push('proxy'+v); return true}});
        put(proxy, 'x', 5);
        var base = {x:1}, child = {__proto__:base, put(k,v){super[k] = v}};
        child.put('x', 6);
        log.push(base.x, child.x);
        var key = {toString(){log.push('key');return 'x'}};
        put(a, key, 7);
        log.join(',')
        "#,
        "999,own1,proto2,3,TypeError,proxy5,1,6,key,proto7",
    );
}

#[test]
fn indexed_reads_and_length_respect_holes_getters_and_exotics() {
    check(
        r#"
        function pair(v) { return [v[1],v.length].join('/') }
        var a = [0,1,2], log = [pair(a)];
        delete a[1];
        Object.setPrototypeOf(a, {get 1(){return 8}});
        log.push(pair(a), pair(new Uint8Array([4,5])), pair('ab😀'));
        log.push(pair(new Proxy([0,1], {get(t,k){return 'p'+k}})));
        var b = {'01':0,1:1};
        b['01'] = 2; b['1'] = 3;
        log.push(b['01'], b[1]);
        log.join(',')
        "#,
        "1/3,8/3,5/2,b/4,p1/plength,2,3",
    );
}

#[test]
fn closure_reads_observe_mutation_dynamic_scope_and_uninitialized_bindings() {
    check(
        r#"
        (function(){
            var x = 1, log = [];
            function read(){return x}
            log.push(read()); x++; log.push(read());
            with ({x:3}) { log.push((function(){return x})()); }
            function shadow(){ eval('var x=4'); return (function(){return x})(); }
            log.push(shadow(), read());
            try { (function(){return y})(); } catch(e) { log.push(e.name); }
            let y = 5;
            return log.join(',');
        })()
        "#,
        "1,2,3,4,2,ReferenceError",
    );
}
