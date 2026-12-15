// The oracle's recorder for MSE cases (tools/parity_oracle/media_mse_log.mjs evaluates it in
// each Chrome page; rustkit-engine's media_mse_attach_tests runs the same file): `Rig` logs the
// MediaSource's, its SourceBuffers' and the <video>'s events with the state at each.
const MS_EVENTS = ['sourceopen', 'sourceended', 'sourceclose'];
const SB_EVENTS = ['updatestart', 'update', 'updateend', 'error', 'abort'];
const V_EVENTS = ['loadstart', 'progress', 'suspend', 'abort', 'error', 'emptied', 'stalled',
  'loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough', 'playing', 'waiting',
  'seeking', 'seeked', 'ended', 'durationchange', 'timeupdate', 'play', 'pause', 'resize'];
window.ranges = (r) => { const out = []; for (let i = 0; i < r.length; i++) out.push([+r.start(i).toFixed(4), +r.end(i).toFixed(4)]); return out; };
window.dur = (d) => (Number.isFinite(d) ? +d.toFixed(4) : String(d));
window.Rig = class {
  constructor() {
    this.log = [];
    this.v = document.createElement('video');
    this.v.muted = true;
    this.ms = new MediaSource();
    this.sbs = [];
    for (const e of MS_EVENTS) this.ms.addEventListener(e, () => this.push(`ms:${e}:${this.ms.readyState}:d${dur(this.ms.duration)}`));
    for (const e of ['addsourcebuffer', 'removesourcebuffer']) this.ms.sourceBuffers.addEventListener(e, () => this.push(`list:${e}:${this.ms.sourceBuffers.length}`));
    for (const e of V_EVENTS) {
      this.v.addEventListener(e, () => {
        const v = this.v;
        const s = `v:${e}:rs${v.readyState}:ns${v.networkState}:p${+v.paused}:s${+v.seeking}:e${+v.ended}`;
        const last = this.log[this.log.length - 1];
        if (e === 'timeupdate' && last && last.startsWith('v:timeupdate')) this.log[this.log.length - 1] = 'v:timeupdate+' + s.slice('v:timeupdate'.length);
        else this.push(s);
      });
    }
  }
  push(s) { this.log.push(s); }
  mark(m) { this.log.push('<' + m + '>'); }
  async open() {
    this.url = URL.createObjectURL(this.ms);
    this.mark('src=objectURL');
    this.v.src = this.url;
    document.body.appendChild(this.v);
    await new Promise((r) => this.ms.addEventListener('sourceopen', r, { once: true }));
  }
  add(type) {
    const sb = this.ms.addSourceBuffer(type);
    const i = this.sbs.length;
    this.sbs.push(sb);
    for (const e of SB_EVENTS) sb.addEventListener(e, () => this.push(`sb${i}:${e}:u${+sb.updating}:${JSON.stringify(ranges(sb.buffered))}`));
    return sb;
  }
  async bytes(path) { return new Uint8Array(await (await fetch(path)).arrayBuffer()); }
  async append(i, path, label) {
    const data = typeof path === 'string' ? await this.bytes(path) : path;
    const sb = this.sbs[i];
    this.mark(`sb${i}.append ${label || path}`);
    sb.appendBuffer(data);
    this.push(`sync:updating=${+sb.updating}`);
    await new Promise((r) => sb.addEventListener('updateend', r, { once: true }));
    return this.state();
  }
  state() {
    return {
      sb: this.sbs.map((sb) => ranges(sb.buffered)),
      v: ranges(this.v.buffered),
      ms_duration: dur(this.ms.duration),
      v_duration: dur(this.v.duration),
      rs: this.v.readyState,
      w: this.v.videoWidth,
      h: this.v.videoHeight,
      ms_state: this.ms.readyState,
    };
  }
  until(type, ms) {
    return new Promise((r) => {
      this.v.addEventListener(type, () => r(true), { once: true });
      setTimeout(() => r(false), ms);
    });
  }
  centre() {
    const c = document.createElement('canvas');
    c.width = this.v.videoWidth; c.height = this.v.videoHeight;
    const ctx = c.getContext('2d');
    ctx.drawImage(this.v, 0, 0);
    return Array.from(ctx.getImageData(c.width >> 1, c.height >> 1, 1, 1).data).slice(0, 3);
  }
};
window.sleep = (ms) => new Promise((r) => setTimeout(r, ms));
