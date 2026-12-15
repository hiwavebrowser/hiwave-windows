// MEDIA-AVF M1 step 5 (docs/design/MEDIA_AVF.md §3.6): the controls of `<video controls>`
// and `<audio controls>`. A closed user-agent shadow root of ordinary elements, styled
// inline, laid out inside the media element's box by the engine, and driven only through
// the element's public API (play/pause, currentTime, muted, volume), as a page's own
// controls would be. The engine asks for them (`__rk.mediaControls(id)`, dom.rs) once per
// media element that has `controls`; it lays the tree out only while the element has the
// attribute.
//
// Look: Chrome 148's default controls, measured by tools/parity_oracle/media_controls_log.mjs
// (docs/diagnostics/2026-12-07/media_controls_cft148.json). Each element carries Chrome's
// `pseudo` name, so a test compares it with Chrome's part of that name. Sizes and positions
// are Chrome's; the icons are drawn here, not Chrome's.
//
// States (docs/diagnostics/2026-12-07/media_controls_states_cft148.json, from
// tools/parity_oracle/media_controls_states_log.mjs): the loading spinner while the metadata
// loads (and, not measured, while playing stalls); the bar hidden while playing with the
// pointer away from the element (Chrome 148 keeps it while the pointer is over, still or
// not: no idle timer); the volume slider opening on the volume control's hover or focus;
// Tab through the buttons in Chrome's order with its focus ring; Space on the focused
// video toggles play. Chrome 148 shows no big centre play button, so there is none.
//
// Not yet: the fullscreen and overflow (⋮) buttons do nothing (no overflow menu); the
// spinner is a still arc, not Chrome's animation; arrow keys do not seek or change the
// volume.
(function (g) {
    var document = g.document;
    if (!document || !__rk.uaShadow) return;

    // Chrome 148's narrow-width rule: which parts it keeps as the element narrows, from a
    // 1 px sweep of the element's width (the receipt's `sweep`). Fitted to Chrome 148, not
    // from a spec: a part shows once the element is at least this wide. The overflow
    // button and the scrubber always show. Chrome counts the parts' widths in priority
    // order; these are its thresholds for "0:00" and "/ 0:02" texts, which longer
    // durations would move.
    var VIDEO_MIN = { play: 122, mute: 170, fullscreen: 197, time: 245, remaining: 281 };
    var AUDIO_MIN = { play: 100, mute: 143, time: 175, remaining: 211 };

    function svg(body, fill) {
        return 'url("data:image/svg+xml,' + encodeURIComponent(
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="' + fill + '">' + body + '</svg>') + '")';
    }
    var ICONS = {
        play: '<path d="M8 5v14l11-7z"/>',
        pause: '<path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z"/>',
        mute: '<path d="M3 9v6h4l5 5V4L7 9H3zm13.5 3A4.5 4.5 0 0 0 14 8v8a4.5 4.5 0 0 0 2.5-4zM14 3.2v2.1a7 7 0 0 1 0 13.4v2.1a9 9 0 0 0 0-17.6z"/>',
        muted: '<path d="M16.5 12A4.5 4.5 0 0 0 14 8v2.2l2.5 2.5V12zM19 12c0 .9-.2 1.8-.5 2.6l1.5 1.5A8.8 8.8 0 0 0 21 12a9 9 0 0 0-7-8.8v2.1a7 7 0 0 1 5 6.7zM4.3 3 3 4.3 7.7 9H3v6h4l5 5v-6.7l4.3 4.2c-.7.5-1.4.9-2.3 1.2v2.1a9 9 0 0 0 3.7-1.8l2 2 1.3-1.3-9-9L4.3 3zM12 4 9.9 6.1 12 8.2V4z"/>',
        fullscreen: '<path d="M7 14H5v5h5v-2H7v-3zm-2-4h2V7h3V5H5v5zm12 7h-3v2h5v-5h-2v3zM14 5v2h3v3h2V5h-5z"/>',
        overflow: '<path d="M12 8a2 2 0 1 0 0-4 2 2 0 0 0 0 4zm0 2a2 2 0 1 0 0 4 2 2 0 0 0 0-4zm0 6a2 2 0 1 0 0 4 2 2 0 0 0 0-4z"/>'
    };

    // "0:00", "1:05", "1:02:03": Chrome's time format.
    function clock(t) {
        if (!isFinite(t) || t < 0) t = 0;
        t = Math.floor(t);
        var h = Math.floor(t / 3600), m = Math.floor(t / 60) % 60, s = t % 60;
        var ss = (s < 10 ? '0' : '') + s;
        return h > 0 ? h + ':' + (m < 10 ? '0' : '') + m + ':' + ss : m + ':' + ss;
    }

    function part(parent, pseudo, css, label, role) {
        var el = document.createElement('div');
        el.setAttribute('pseudo', pseudo);
        el.setAttribute('style', css);
        if (label) {
            // A button or slider: in the Tab order, as Chrome's inputs are.
            el.setAttribute('role', role || 'button');
            el.setAttribute('aria-label', label);
            el.setAttribute('tabindex', '0');
        }
        parent.appendChild(el);
        return el;
    }

    function build(media) {
        var root = __rk.uaShadow(media);
        if (!root) return;
        var video = media.localName === 'video';
        var size = video ? 48 : 32;
        var ink = video ? '#fff' : '#000';
        var button = 'flex:none;width:' + size + 'px;height:' + size + 'px;background-repeat:no-repeat;' +
            'background-position:center;background-size:20px;cursor:default;';
        var text = 'flex:none;white-space:nowrap;font-family:Roboto-Regular,Roboto,sans-serif;font-size:14px;';
        var c = {};
        c.root = part(root, '-webkit-media-controls',
            'display:flex;flex-direction:column;width:100%;height:100%;box-sizing:border-box;' +
            'font-family:Roboto,Noto,sans-serif;font-size:14px;color:' + ink + ';text-align:left;');
        var panel;
        if (video) {
            panel = part(c.root, '-webkit-media-controls-panel',
                'flex:1 1 auto;display:flex;flex-direction:column;justify-content:flex-end;min-height:0;' +
                'background-image:linear-gradient(rgba(0,0,0,0),rgba(0,0,0,0.6));background-repeat:no-repeat;' +
                'background-position:bottom;background-size:100% 112px;');
            c.panel = panel;
            // Chrome's spinner frame: 72x72, centred over the element less its 24 px
            // scrubber (the auto margins centre it above the 72 px bar; 24 px down).
            c.spinner = part(panel, '-internal-media-controls-loading-panel-spinner-frame',
                'flex:none;align-self:center;width:72px;height:72px;margin:auto 0;position:relative;top:24px;' +
                'display:none;background-repeat:no-repeat;background-position:center;background-size:72px;' +
                'background-image:' + svg('<path d="M12 2.5A9.5 9.5 0 1 1 2.5 12" fill="none" stroke="#fff" ' +
                'stroke-width="1.5" stroke-linecap="round"/>', 'none') + ';');
            c.row = part(panel, '-internal-media-controls-button-panel',
                'flex:none;display:flex;height:48px;padding-left:16px;align-items:stretch;');
        } else {
            var enclosure = part(c.root, '-webkit-media-controls-enclosure',
                'flex:1 1 auto;display:flex;background-color:rgb(241,243,244);border-radius:27px;');
            panel = part(enclosure, '-webkit-media-controls-panel',
                'flex:1 1 auto;min-width:0;display:flex;align-items:center;padding:0 10px;');
            c.row = panel;
        }
        c.play = part(c.row, '-webkit-media-controls-play-button', button + (video ? 'margin-left:-16px;' : ''), 'play');
        c.time = part(c.row, '-webkit-media-controls-current-time-display', text +
            (video ? 'height:48px;line-height:48px;' : 'height:16px;line-height:16px;margin-left:5px;opacity:0.87;'));
        c.remaining = part(c.row, '-webkit-media-controls-time-remaining-display', text + 'margin-left:4px;' +
            (video ? 'height:48px;line-height:48px;' : 'height:16px;line-height:16px;opacity:0.87;'));
        // The scrubber: a 4 px track inside Chrome's 24 px (video) or 32 px (audio) box.
        var scrub = 'box-sizing:border-box;padding:' + (video ? '10px' : '14px') + ' 16px;cursor:default;';
        if (video) {
            part(c.row, '-internal-media-controls-button-spacer', 'flex:1 1 0;min-width:0;');
        }
        c.timeline = part(c.row, '-webkit-media-controls-timeline', video
            ? 'flex:none;height:24px;' + scrub
            : 'flex:1 1 0;min-width:32px;height:32px;' + scrub, (video ? 'video' : 'audio') + ' time scrubber', 'slider');
        c.row.removeChild(c.timeline);
        c.track = part(c.timeline, '-internal-track',
            'height:4px;border-radius:2px;background-color:' + (video ? 'rgba(255,255,255,0.3)' : 'rgba(0,0,0,0.2)') + ';');
        c.played = part(c.track, '-internal-track-segment-highlight-before',
            'width:0;height:4px;border-radius:2px;background-color:' + (video ? '#fff' : 'rgb(95,99,104)') + ';');
        c.volume = part(c.row, '-webkit-media-controls-volume-control-container',
            'flex:none;display:flex;height:' + size + 'px;position:relative;');
        // The volume slider (video): closed, 0 wide but in the Tab order; open (the
        // container's hover or focus), 52 wide after 16 px, a dark pill behind it and mute
        // (Chrome 148: the container 116 wide, growing to the left).
        if (video) {
            c.hoverBackground = part(c.volume, '-webkit-media-controls-volume-control-hover-background',
                'display:none;position:absolute;left:0;top:6px;width:112px;height:36px;border-radius:18px;' +
                'background-color:rgb(32,33,36);opacity:0.71;');
            c.slider = part(c.volume, '-webkit-media-controls-volume-slider',
                'flex:none;width:0;height:48px;overflow:hidden;opacity:0;position:relative;cursor:pointer;', 'volume', 'slider');
            c.sliderTrack = part(c.slider, '-internal-volume-track',
                'margin-top:22px;height:4px;border-radius:2px;background-color:rgba(255,255,255,0.3);');
            c.sliderFill = part(c.sliderTrack, '-internal-volume-track-fill',
                'height:4px;border-radius:2px;background-color:#fff;width:100%;');
        }
        c.mute = part(c.volume, '-webkit-media-controls-mute-button', button + 'position:relative;', 'mute');
        if (video) {
            c.fullscreen = part(c.row, '-webkit-media-controls-fullscreen-button', button +
                'background-image:' + svg(ICONS.fullscreen, ink) + ';', 'enter full screen');
            panel.appendChild(c.timeline);
        } else {
            c.row.insertBefore(c.timeline, c.volume);
        }
        c.overflow = part(c.row, '-internal-media-controls-overflow-button', button +
            'background-image:' + svg(ICONS.overflow, ink) + ';', 'show more media controls');

        c.play.addEventListener('click', function () {
            if (media.paused) {
                var p = media.play();
                if (p && typeof p.catch === 'function') p.catch(function () {});
            } else {
                media.pause();
            }
        });
        c.mute.addEventListener('click', function () { media.muted = !media.muted; });
        if (c.slider) {
            c.slider.addEventListener('click', function (e) {
                var r = c.sliderTrack.getBoundingClientRect();
                if (r.width > 0) media.volume = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
            });
        }
        c.timeline.addEventListener('click', function (e) {
            var d = media.duration;
            var r = c.track.getBoundingClientRect();
            if (!isFinite(d) || !(r.width > 0)) return;
            media.currentTime = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width)) * d;
        });

        // The volume slider opens while the pointer is over its container or the focus is
        // on the slider or mute.
        var volumeHovered = false, volumeFocused = false;
        function volumeOpen() {
            if (!c.slider) return;
            var open = volumeHovered || volumeFocused;
            c.slider.style.width = open ? '52px' : '0';
            c.slider.style.marginLeft = open ? '16px' : '0';
            c.slider.style.opacity = open ? '1' : '0';
            c.hoverBackground.style.display = open ? 'block' : 'none';
        }
        if (c.slider) {
            c.volume.addEventListener('mouseover', function () { volumeHovered = true; volumeOpen(); });
            c.volume.addEventListener('mouseout', function (e) {
                if (e.relatedTarget && c.volume.contains(e.relatedTarget)) return;
                volumeHovered = false;
                volumeOpen();
            });
        }

        // Keyboard focus draws Chrome's ring (outline auto, rgb(0, 95, 204)); a press
        // focuses with none.
        var pressed = false;
        c.root.addEventListener('mousedown', function () { pressed = true; });
        [c.play, c.slider, c.mute, c.fullscreen, c.overflow, c.timeline].forEach(function (el) {
            if (!el) return;
            el.addEventListener('focus', function () {
                if (!pressed) {
                    el.style.outlineStyle = 'auto';
                    el.style.outlineWidth = '1px';
                    el.style.outlineColor = 'rgb(0,95,204)';
                }
                pressed = false;
                if (el === c.slider || el === c.mute) { volumeFocused = true; volumeOpen(); }
                focusWithin = true;
            });
            el.addEventListener('blur', function () {
                el.style.outlineStyle = '';
                el.style.outlineWidth = '';
                el.style.outlineColor = '';
                if (el === c.slider || el === c.mute) { volumeFocused = false; volumeOpen(); }
                focusWithin = false;
                visibility();
            });
            // Space and Enter press a focused button.
            el.addEventListener('keydown', function (e) {
                if ((e.key === ' ' || e.key === 'Enter') && el.getAttribute('role') === 'button') {
                    e.preventDefault();
                    el.click();
                }
            });
        });
        // Space on the focused media element itself toggles play (Chrome 148; 'k' does not).
        media.addEventListener('keydown', function (e) {
            if (e.defaultPrevented || e.key !== ' ' || e.ctrlKey || e.altKey || e.metaKey) return;
            if (__rk.focusedElement && __rk.focusedElement() !== media) return;
            e.preventDefault();
            c.play.click();
        });

        // While playing, the bar hides when the pointer is not over the element (Chrome 148:
        // the fade starts ~0.25 s in, opacity over 1 s, then display: none) and comes back
        // when it is, or when play stops.
        var hovered = false, focusWithin = false, hideTimer = 0, goneTimer = 0, hidden = false;
        media.addEventListener('mouseover', function () { hovered = true; visibility(); });
        media.addEventListener('mouseout', function (e) {
            if (e.relatedTarget === media) return;
            hovered = false;
            visibility();
        });
        function visibility() {
            if (!c.panel) return;
            var hide = !media.paused && !hovered && !focusWithin;
            if (hide === hidden) return;
            hidden = hide;
            clearTimeout(hideTimer);
            clearTimeout(goneTimer);
            if (hide) {
                hideTimer = setTimeout(function () {
                    c.panel.style.transition = 'opacity 1s';
                    c.panel.style.opacity = '0';
                    goneTimer = setTimeout(function () { c.panel.style.display = 'none'; }, 1000);
                }, 250);
            } else {
                c.panel.style.display = '';
                c.panel.style.transition = 'opacity 0.25s';
                c.panel.style.opacity = '1';
            }
        }

        // `as`: the display a shown part takes when it is not a block (the volume
        // container is a flex row).
        function show(el, on, as) { el.style.display = on ? (as || '') : 'none'; }
        function update() {
            var w = media.getBoundingClientRect().width;
            var min = video ? VIDEO_MIN : AUDIO_MIN;
            var d = media.duration, known = isFinite(d) && d > 0;
            var has = media.readyState > 0;
            show(c.play, w >= min.play);
            show(c.volume, w >= min.mute, 'flex');
            if (c.fullscreen) show(c.fullscreen, w >= min.fullscreen);
            show(c.time, w >= min.time);
            // A video without a duration shows no remaining time; audio shows "/ 0:00".
            show(c.remaining, w >= min.remaining && (known || !video));
            c.time.textContent = clock(media.currentTime);
            c.remaining.textContent = '/ ' + clock(known ? d : 0);
            c.played.style.width = (known ? Math.min(100, 100 * media.currentTime / d) : 0) + '%';
            c.play.style.backgroundImage = svg(media.paused ? ICONS.play : ICONS.pause, ink);
            c.play.setAttribute('aria-label', media.paused ? 'play' : 'pause');
            c.mute.style.backgroundImage = svg(media.muted ? ICONS.muted : ICONS.mute, ink);
            c.mute.setAttribute('aria-label', media.muted ? 'unmute' : 'mute');
            // Chrome dims what cannot act yet; its empty video's backdrop is dark grey.
            var dim = has ? '1' : '0.3';
            c.play.style.opacity = dim;
            c.mute.style.opacity = dim;
            if (c.fullscreen) c.fullscreen.style.opacity = dim;
            c.overflow.style.opacity = video ? dim : '1';
            if (video) c.root.style.backgroundColor = has ? '' : 'rgb(51,51,51)';
            // The spinner: loading the metadata, or (not measured) playing without data.
            if (c.spinner) {
                var loading = (media.networkState === 2 && media.readyState === 0) || (!media.paused && media.readyState > 0 && media.readyState < 3);
                show(c.spinner, loading);
            }
            if (c.slider) c.sliderFill.style.width = Math.round(100 * (media.muted ? 0 : media.volume)) + '%';
            visibility();
        }
        ['loadstart', 'loadedmetadata', 'durationchange', 'timeupdate', 'play', 'pause', 'playing',
            'seeked', 'ended', 'emptied', 'volumechange', 'error', 'waiting', 'canplay'].forEach(function (type) {
            media.addEventListener(type, update);
        });
        if (typeof g.ResizeObserver === 'function') new g.ResizeObserver(update).observe(media);
        update();
    }

    __rk.buildMediaControls = build;
})(globalThis);
