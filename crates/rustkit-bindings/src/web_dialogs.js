// window.alert, confirm and prompt (DIALOGS-ALERT-CONFIRM-PROMPT): each asks the
// embedder through __rk.modal, which blocks until the dialog is answered (the
// page's script, timers included, waits for it, as in Chrome). The answer is
// JSON: null (cancelled, or not shown) or the accepted text.
//
// What the page gets is Chrome 148's (tools/parity_oracle/dialog_cases.json):
// alert -> undefined; confirm -> true / false; prompt -> the text, or null.
// A missing message or default is "", anything else is String()ed.
(function () {
    var g = globalThis, modal = __rk.modal, realm = __realm;
    function text(v) { return v === undefined ? '' : String(v); }
    function ask(kind, message, value) {
        var request = JSON.stringify({ kind: kind, message: message, value: value, frame: g.top !== g });
        var answer = modal(realm, request);
        return typeof answer === 'string' ? JSON.parse(answer) : null;
    }
    var methods = {
        alert: function alert() { ask('alert', text(arguments[0]), ''); },
        confirm: function confirm() { return ask('confirm', text(arguments[0]), '') !== null; },
        prompt: function prompt() {
            var answer = ask('prompt', text(arguments[0]), text(arguments[1]));
            return typeof answer === 'string' ? answer : null;
        }
    };
    Object.keys(methods).forEach(function (name) {
        Object.defineProperty(g, name, { value: methods[name], writable: true, enumerable: true, configurable: true });
    });
})();
