//! SYNC-XHR: a synchronous XMLHttpRequest on the window (`open(m, url, false)`)
//! through a real page load. Every expected line is what Chrome for Testing
//! 148.0.7778.216 logs for the same page
//! (`tools/parity_oracle/sync_xhr_log.mjs`, output in
//! `docs/diagnostics/2026-12-02/sync_xhr/cft148.txt`). JetStream's
//! multi-inspector-code-load loads its code this way.

use super::*;
use crate::script_net_tests::serve_routes;

/// The page's log helpers, as in the oracle script: `R(f)` records `ok:<value>`
/// or `throw:<name>:<DOMException or constructor>`; `watch(x)` logs every
/// event with the readyState it saw.
const HARNESS: &str = r#"<script>
var L=[];function log(s){L.push(String(s));}
function R(f){try{var v=f();return 'ok:'+v;}catch(e){return 'throw:'+(e&&e.name)+':'+(e instanceof DOMException?'DOMException':(e&&e.constructor&&e.constructor.name));}}
function watch(x){['readystatechange','loadstart','progress','load','loadend','error','abort','timeout'].forEach(function(t){x.addEventListener(t,function(e){log('ev '+t+' rs='+x.readyState+(e.lengthComputable!==undefined?' lc='+e.lengthComputable+' loaded='+e.loaded+' total='+e.total:''));});});
 ['loadstart','progress','load','loadend'].forEach(function(t){x.upload.addEventListener(t,function(){log('upload '+t);});});}
</script>"#;

/// Load `body` (the case's script) as the page at `/`, with `/text` and
/// `/code.js` as fixed routes, and return the page's log lines.
fn run_case(body: &str) -> Vec<String> {
    run_case_with(EngineConfig::default(), body)
}

fn run_case_with(config: EngineConfig, body: &str) -> Vec<String> {
    let page = format!("<!doctype html><html><head>{HARNESS}</head><body>{body}</body></html>");
    let server = serve_routes(vec![
        ("/", "text/html", page),
        ("/text", "text/plain", "sync body".to_string()),
        ("/code.js", "text/javascript", "function fromCode(){return \"code ran\";}".to_string()),
    ]);
    let mut engine = Engine::new(config).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let url = Url::parse(&format!("http://127.0.0.1:{}/", server.port)).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, url)).expect("load_url");
    let log = engine.execute_script(view, "L.join('\\n')").unwrap();
    // The value comes back as `String("...")`, escaped as a Rust debug string.
    let quoted = log.strip_prefix("String(\"").and_then(|s| s.strip_suffix("\")")).unwrap_or(&log);
    let mut text = String::new();
    let mut chars = quoted.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n') => text.push('\n'),
                Some(other) => text.push(other),
                None => {}
            },
            (c, false) => text.push(c),
        }
    }
    text.split('\n').map(str::to_string).collect()
}

fn lines(expected: &str) -> Vec<String> {
    expected.trim().lines().map(|l| l.trim().to_string()).collect()
}

#[test]
fn a_sync_get_fires_readystatechange_load_and_loadend_inside_send() {
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();watch(x);
        log('open '+R(function(){x.open('GET','/text',false);}));log('rs after open='+x.readyState);
        log('send '+R(function(){return x.send();}));
        log('rs='+x.readyState+' status='+x.status+' statusText='+x.statusText+' type='+JSON.stringify(x.responseType));
        log('text='+JSON.stringify(x.responseText)+' response='+JSON.stringify(x.response));
        log('ctype='+x.getResponseHeader('content-type')+' url='+x.responseURL.replace(location.origin,''));
        </script>"#,
    );
    assert_eq!(
        got,
        lines(
            r#"
            ev readystatechange rs=1
            open ok:undefined
            rs after open=1
            ev readystatechange rs=4
            ev load rs=4 lc=false loaded=9 total=0
            ev loadend rs=4 lc=false loaded=9 total=0
            send ok:undefined
            rs=4 status=200 statusText=OK type=""
            text="sync body" response="sync body"
            ctype=text/plain url=/text
            "#
        )
    );
}

#[test]
fn code_loaded_synchronously_can_be_evaluated_at_once() {
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.open('GET','/code.js',false);x.send();
        log('status='+x.status);log('eval '+R(function(){return (0,eval)(x.responseText);}));log('fromCode='+(typeof fromCode==='function'?fromCode():'missing'));
        </script>"#,
    );
    assert_eq!(got, lines("status=200\neval ok:undefined\nfromCode=code ran"));
}

#[test]
fn response_type_other_than_text_is_refused_for_a_sync_request() {
    let before = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.responseType='json';
        log('open '+R(function(){x.open('GET','/text',false);}));log('rs='+x.readyState+' type='+x.responseType);
        </script>"#,
    );
    assert_eq!(before, lines("open throw:InvalidAccessError:DOMException\nrs=0 type=json"));
    let after = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.open('GET','/text',false);
        log('set '+R(function(){x.responseType='json';}));log('type='+JSON.stringify(x.responseType));
        log('set text '+R(function(){x.responseType='text';}));log('type='+JSON.stringify(x.responseType));
        log('send '+R(function(){x.send();}));log('status='+x.status+' text='+JSON.stringify(x.responseText));
        var y=new XMLHttpRequest();y.open('GET','/text',false);
        log('set ab '+R(function(){y.responseType='arraybuffer';}));log('type='+JSON.stringify(y.responseType));
        </script>"#,
    );
    assert_eq!(
        after,
        lines(
            r#"
            set throw:InvalidAccessError:DOMException
            type=""
            set text throw:InvalidAccessError:DOMException
            type=""
            send ok:undefined
            status=200 text="sync body"
            set ab throw:InvalidAccessError:DOMException
            type=""
            "#
        )
    );
}

#[test]
fn a_timeout_is_refused_for_a_sync_request() {
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.timeout=500;
        log('open '+R(function(){x.open('GET','/text',false);}));log('rs='+x.readyState+' timeout='+x.timeout);
        log('send '+R(function(){x.send();}));log('status='+x.status);
        var y=new XMLHttpRequest();y.open('GET','/text',false);
        log('set '+R(function(){y.timeout=500;}));log('timeout='+y.timeout);
        </script>"#,
    );
    assert_eq!(
        got,
        lines(
            r#"
            open throw:InvalidAccessError:DOMException
            rs=0 timeout=500
            send throw:InvalidStateError:DOMException
            status=0
            set throw:InvalidAccessError:DOMException
            timeout=0
            "#
        )
    );
}

#[test]
fn an_http_error_status_is_a_response_not_a_throw() {
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();watch(x);x.open('GET','/missing',false);
        log('send '+R(function(){x.send();}));log('rs='+x.readyState+' status='+x.status);
        </script>"#,
    );
    // The body (and so `loaded`) is this server's 404 text, not Chrome's case's.
    assert_eq!(got.len(), 6, "{got:?}");
    assert_eq!(got[..2], lines("ev readystatechange rs=1\nev readystatechange rs=4")[..], "{got:?}");
    assert!(got[2].starts_with("ev load rs=4 lc=false loaded="), "{got:?}");
    assert!(got[3].starts_with("ev loadend rs=4 lc=false loaded="), "{got:?}");
    assert_eq!(got[4..], lines("send ok:undefined\nrs=4 status=404")[..]);
}

#[test]
fn a_network_error_throws_network_error_from_send_without_further_events() {
    // A private address other than the page's own: the policy refuses it, which
    // the page sees as a network error, as Chrome's hung-up connection.
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();watch(x);x.open('GET','http://127.0.0.2:'+location.port+'/secret',false);
        log('send '+R(function(){x.send();}));log('rs='+x.readyState+' status='+x.status+' text='+JSON.stringify(x.responseText));
        </script>"#,
    );
    assert_eq!(
        got,
        lines(
            r#"
            ev readystatechange rs=1
            send throw:NetworkError:DOMException
            rs=4 status=0 text=""
            "#
        )
    );
}

#[test]
fn a_sync_request_follows_redirects_and_posts_its_body() {
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.open('GET','/redir_text',false);x.send();
        log('status='+x.status+' url='+x.responseURL.replace(location.origin,'')+' text='+JSON.stringify(x.responseText));
        var y=new XMLHttpRequest();watch(y);y.open('POST','/echo',false);y.setRequestHeader('content-type','text/plain');
        log('send '+R(function(){y.send('hello sync');}));log('status='+y.status+' text='+JSON.stringify(y.responseText));
        </script>"#,
    );
    assert_eq!(
        got,
        lines(
            r#"
            status=200 url=/text text="sync body"
            ev readystatechange rs=1
            ev readystatechange rs=4
            ev load rs=4 lc=false loaded=10 total=0
            ev loadend rs=4 lc=false loaded=10 total=0
            send ok:undefined
            status=200 text="hello sync"
            "#
        )
    );
}

#[test]
fn send_blocks_and_no_other_task_runs_meanwhile() {
    // `/slow` answers after 300 ms (Chrome's case waited 500 ms: blocked >= 400).
    let got = run_case(
        r#"<script>
        var fired=false;setTimeout(function(){fired=true;log('timer ran');},0);
        var t0=Date.now();var x=new XMLHttpRequest();x.open('GET','/slow',false);x.send();var dt=Date.now()-t0;
        log('blocked>=250ms='+(dt>=250)+' timer fired during send='+fired+' status='+x.status);
        </script>"#,
    );
    assert_eq!(got, lines("blocked>=250ms=true timer fired during send=false status=200\ntimer ran"));
}

#[test]
fn a_finished_sync_request_can_be_reopened_and_aborted() {
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.open('GET','/text',false);x.send();var a=x.responseText;
        x.open('GET','/code.js',false);log('rs after reopen='+x.readyState+' text='+JSON.stringify(x.responseText));x.send();
        log('first='+JSON.stringify(a)+' second has fromCode='+(x.responseText.indexOf('fromCode')>=0));
        log('abort '+R(function(){x.abort();}));log('rs after abort='+x.readyState+' status='+x.status);
        </script>"#,
    );
    assert_eq!(
        got,
        lines(
            r#"
            rs after reopen=1 text=""
            first="sync body" second has fromCode=true
            abort ok:undefined
            rs after abort=0 status=0
            "#
        )
    );
}

#[test]
fn abort_after_an_async_request_finished_resets_the_response_too() {
    // The control case for the one above: Chrome 148 resets an asynchronous request's response
    // when abort() finds it DONE, as it does a synchronous one's.
    let got = run_case(
        r#"<script>
        var x=new XMLHttpRequest();x.open('GET','/text');x.onloadend=function(){
          log('done rs='+x.readyState+' status='+x.status);
          log('abort '+R(function(){x.abort();}));log('rs after abort='+x.readyState+' status='+x.status+' text='+JSON.stringify(x.responseText)+' headers='+JSON.stringify(x.getAllResponseHeaders()));
        };x.send();</script>"#,
    );
    assert_eq!(
        got,
        lines(
            r#"
            done rs=4 status=200
            abort ok:undefined
            rs after abort=0 status=0 text="" headers=""
            "#
        )
    );
}

#[test]
fn the_network_wait_is_not_charged_to_the_script_budget() {
    // A load budget of 150 ms with scripts stopped at it, and a request that takes 300 ms: the
    // wait is not script, so the script goes on past it (its next host call is not stopped) and
    // the next script still runs. Charged, the DOM write after send() would stop the script and
    // the second script would be over budget.
    let config = EngineConfig { script_budget_ms: 150, interrupt_scripts_at_budget: true, ..EngineConfig::default() };
    let got = run_case_with(
        config,
        r#"<script>
        var x=new XMLHttpRequest();x.open('GET','/slow',false);x.send();
        document.body.setAttribute('data-after','1');log('after send status='+x.status);
        </script><script>log('second script ran');</script>"#,
    );
    assert_eq!(got, lines("after send status=200\nsecond script ran"));
}
