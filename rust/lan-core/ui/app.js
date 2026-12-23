// lan-projects web UI — mobile-app style: bottom tabs (设备 / 传输 / 历史 / 设置).
// Talks only to the local Rust daemon.
(function () {
    'use strict';
    var $ = function (id) { return document.getElementById(id); };
    var state = null;
    var lastStateText = '';
    var historyItems = [];
    var historySaveDir = '';
    var historyAt = 0;
    var sendingPeer = null;
    var sendingGuest = null;
    var offerKey = '';
    var fastFlow = null;
    var fastInfo = null;
    var lastFastCmdId = '';
    var lastActiveTransfer = '';
    var manualFast = false;
    var fastLinkPeerIp = '';
    var fastLinkPeerName = '';
    var fastLinkSending = false;
    var fastAutoStarted = false;
    var lastFastBusyRendered = false;
    var fastPendingJoin = null;
    var nativeSendStopHotspot = false;
    var peersRenderKey = '';
    var guestsRenderKey = '';
    var activeChannel = 'idle';
    var lastChannelName = '';
    var lastChannelPeer = '';
    var rejectedOfferId = '';

    function sameSlash24(a, b) {
        if (!a || !b) return false;
        var pa = String(a).split('.'), pb = String(b).split('.');
        return pa.length === 4 && pb.length === 4 && pa[0] === pb[0] && pa[1] === pb[1] && pa[2] === pb[2];
    }
    // After joining the hotspot, the other phone's peer address changes to its
    // hotspot-subnet IP (OEM hotspots do not always use 192.168.43.1 — some
    // use a 10.x private subnet). Pick the same-subnet peer by name and retry "joined" there
    // as soon as the updated peer list arrives.
    function resolvePendingFastJoin() {
        if (!fastPendingJoin || !state) return;
        var pj = fastPendingJoin, peers = state.peers || [];
        for (var i = 0; i < peers.length; i++) {
            var p = peers[i];
            if (p.name === pj.peerName && p.host && sameSlash24(p.host, pj.myIp)) {
                sendFastCommand(p.host, { cmd: 'joined', id: pj.cmdId, peer_ip: pj.myIp });
                fastLinkPeerIp = p.host;
                setChannel('fast', p.host);
                if (fastLinkPeerName === pj.peerName || !fastLinkPeerName) {
                    fastInfo = { active: true, pct: 0, text: '热点已互联 ✓ 任意一方都可以发送文件',
                        msg: '对方：' + (pj.peerName || '对方') + '（' + p.host + '）' };
                    renderProgress();
                }
                fastPendingJoin = null;
                return;
            }
        }
    }
    var toastTimer = null;
    var updateInfo = null;
    var updateDownloading = false;
    var updatePaused = false;
    var updatePausing = false;
    var currentVersion = '';

    function fmtSize(b) {
        b = Number(b) || 0;
        if (b < 1024) return b + ' B';
        var kb = b / 1024;
        if (kb < 1024) return kb.toFixed(1) + ' KB';
        var mb = kb / 1024;
        if (mb < 1024) return mb.toFixed(1) + ' MB';
        return (mb / 1024).toFixed(2) + ' GB';
    }
    function fmtTime(t) {
        var d = new Date((Number(t) || 0) * 1000);
        function p(n) { return n < 10 ? '0' + n : '' + n; }
        return p(d.getMonth() + 1) + '-' + p(d.getDate()) + ' ' + p(d.getHours()) + ':' + p(d.getMinutes());
    }
    function fmtDateTime(t) {
        var d = new Date((Number(t) || 0) * 1000);
        function p(n) { return n < 10 ? '0' + n : '' + n; }
        return p(d.getMonth() + 1) + '/' + p(d.getDate()) + ' ' + p(d.getHours()) + ':' + p(d.getMinutes());
    }
    function toast(msg) {
        var text = String(msg == null ? '' : msg);
        try {
            if (window.LanApp && typeof window.LanApp.nativeToast === 'function') {
                window.LanApp.nativeToast(text);
                return;
            }
        } catch (e) { /* fall back to the in-page toast */ }
        var t = $('toast');
        t.textContent = text; t.hidden = false;
        clearTimeout(toastTimer);
        toastTimer = setTimeout(function () { t.hidden = true; }, 2800);
    }
    function api(path, opts) { return fetch(path, opts || {}).then(function (r) { return r.json(); }); }
    function copyText(text) {
        if (navigator.clipboard && navigator.clipboard.writeText) {
            navigator.clipboard.writeText(text).then(function () { toast('已复制：' + text); }, function () { fallbackCopy(text); });
        } else { fallbackCopy(text); }
    }
    function fallbackCopy(text) {
        try {
            var ta = document.createElement('textarea');
            ta.value = text; ta.style.position = 'fixed'; ta.style.left = '-9999px';
            document.body.appendChild(ta); ta.select(); document.execCommand('copy');
            document.body.removeChild(ta); toast('已复制：' + text);
        } catch (e) { toast('复制失败，请手动记录：' + text); }
    }

    // ---------------------------------------------------------------- tabs
    var TABS = ['devices', 'transfer', 'history', 'settings'];
    function closeSubpages() {
        var wasFast = $('subpageFast') && !$('subpageFast').hidden;
        ['subpageFast', 'subpageNearby', 'subpageGuests', 'subpageUpdate', 'subpageAbout'].forEach(function (id) {
            var el = $(id); if (el) el.hidden = true;
        });
        if (wasFast) setFastReady(false);
    }
    function setFastReady(on) {
        try { api('/api/fast/ready', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ on: !!on }) }).catch(function () {}); } catch (e) { /* ignore */ }
    }
    function showTab(name) {
        if (TABS.indexOf(name) < 0) name = 'devices';
        document.body.classList.toggle('devices-active', name === 'devices');
        for (var i = 0; i < TABS.length; i++) {
            var panel = $('tab-' + TABS[i]);
            if (panel) panel.hidden = (TABS[i] !== name);
        }
        var btns = document.querySelectorAll('.tab-btn');
        for (var j = 0; j < btns.length; j++) {
            var on = btns[j].getAttribute('data-tab') === name;
            btns[j].className = 'tab-btn' + (on ? ' active' : '');
        }
        try { localStorage.setItem('lanp_tab', name); } catch (e) { /* ignore */ }
        if (name === 'history') { renderHistoryTab(); loadHistory(); }
        if (name === 'settings') initSettings();
        if (name === 'devices' && activeChannel !== 'idle' && activeChannel !== 'fast' && !isFastBusy()) setChannel('idle');
        window.scrollTo(0, 0);
    }

    function fastChannelPeerHint() {
        if (fastLinkPeerIp) return fastLinkPeerIp;
        if (fastFlow) return fastFlow.peerHost || (fastFlow.peer && fastFlow.peer.host) || '';
        return '';
    }

    function setChannel(name, peerIp) {
        name = name || 'idle';
        peerIp = peerIp || '';
        activeChannel = name;
        if (name === lastChannelName && peerIp === lastChannelPeer) return;
        var sentName = name, sentPeer = peerIp;
        lastChannelName = name;
        lastChannelPeer = peerIp;
        try {
            api('/api/channel', {
                method: 'POST',
                headers: { 'Content-Type': 'application/json' },
                body: JSON.stringify({ channel: name, peerIp: peerIp })
            }).catch(function () {
                if (lastChannelName === sentName && lastChannelPeer === sentPeer) {
                    lastChannelName = '';
                    lastChannelPeer = '';
                }
            });
        } catch (e) {
            lastChannelName = '';
            lastChannelPeer = '';
        }
    }

    async function refresh() {
        try {
            var r = await fetch('/api/state', { cache: 'no-store' });
            if (!r.ok) return;
            var text = await r.text();
            if (text !== lastStateText) {
                lastStateText = text;
                state = JSON.parse(text);
                render();
                handleFastCommand(state.fast);
                maybeContinueFastByPeer();
                resolvePendingFastJoin();
            }
            if (Date.now() - historyAt > 1500) loadHistory();
        } catch (e) { /* daemon restarting / transient */ }
        if (activeChannel === 'fast' && fastLinkPeerIp && fastLinkPeerIp !== lastChannelPeer) {
            setChannel('fast', fastLinkPeerIp);
        }
    }
    async function loadHistory() {
        historyAt = Date.now();
        try {
            var res = await api('/api/history');
            historyItems = res.items || [];
            historySaveDir = res.saveDir || '';
            var hs = $('historySub');
            if (hs) hs.textContent = '已保存 ' + historyItems.length + ' 条记录 · 查看 / 清空';
            if (!window.LanApp) loadSaveLocation();
            renderStats();
            renderRecentHistory();
            if (!$('tab-history').hidden) renderHistoryTab();
        } catch (e) { /* ignore */ }
    }

    function render() {
        if (!state) return;
        $('deviceName').textContent = state.device;
        $('deviceLine').textContent = '直传端口 ' + state.tcpPort + ' · 局域网直连';
        renderPeers();
        renderGuestsAndUrls();
        renderOffers();
        renderProgress();
        renderStats();
        renderRecentHistory();
        if ($('subpageFast') && !$('subpageFast').hidden) renderFastPeers();
    }
    function renderStats() {
        if (!state) return;
        var peers = (state.peers || []).length;
        var guests = (state.guests || []).length;
        var ns = $('nearbyEntrySub');
        if (ns) ns.textContent = peers ? ('发现 ' + peers + ' 台附近设备 · App 加密直传') : '同一 WiFi / 热点 · App 之间互传';
        var gs = $('guestsEntrySub');
        if (gs) gs.textContent = guests ? (guests + ' 位访客在线 · 点击进入网页互传') : '浏览器打开网页即可互传 · 无需安装';
    }

    function renderPeers() {
        var peers = state.peers || [];
        var fastBusy = isFastBusy();
        var renderKey = (fastBusy ? '1' : '0') + '|' + JSON.stringify(peers);
        if (renderKey === peersRenderKey) return;
        peersRenderKey = renderKey;
        var box = $('peers');
        var hint = $('peersHint');
        $('peerCount').textContent = peers.length;
        box.innerHTML = '';
        if (!peers.length) {
            hint.textContent = '未发现设备：请让另一台手机 / 电脑也打开 lan-projects，并连接同一 WiFi / 热点。';
            return;
        }
        hint.textContent = fastBusy ? '快速传输进行中：已临时禁用普通设备发送，请先完成或断开热点互联' : ('发现 ' + peers.length + ' 台设备 · 点「发送文件」即可直传');
        peers.forEach(function (p) {
            var row = document.createElement('div');
            row.className = 'row-item';
            var avatar = document.createElement('div');
            avatar.className = 'avatar';
            avatar.textContent = (p.name || '?').slice(0, 1).toUpperCase();
            var left = document.createElement('div');
            left.className = 'row-main';
            var name = document.createElement('div');
            name.className = 'name'; name.textContent = p.name || 'lan-projects 设备';
            var sub = document.createElement('div');
            sub.className = 'muted small'; sub.textContent = p.host + ':' + p.port + ' · Rust 加密直传';
            left.appendChild(name); left.appendChild(sub);
            var btn = document.createElement('button');
            if (fastBusy) {
                btn.className = 'btn ghost small'; btn.textContent = '已禁用'; btn.disabled = true;
            } else {
                btn.className = 'btn primary small'; btn.textContent = '发送文件';
                btn.onclick = function () { sendingPeer = p; sendingGuest = null; manualFast = false; var input = $('fileInput'); input.value = ''; input.click(); };
            }
            row.appendChild(avatar); row.appendChild(left); row.appendChild(btn);
            box.appendChild(row);
        });
    }

    function renderGuestsAndUrls() {
        var fastBusy = isFastBusy();
        var urls = state.lanUrls || [];
        var guests = state.guests || [];
        var renderKey = (fastBusy ? '1' : '0') + '|' + JSON.stringify(urls) + '|' + JSON.stringify(guests);
        if (renderKey === guestsRenderKey) return;
        guestsRenderKey = renderKey;
        var urlBox = $('lanUrls');
        urlBox.innerHTML = '';
        if (!urls.length) {
            urlBox.className = 'muted small';
            urlBox.textContent = '（未检测到局域网地址，请确认已连接 WiFi / 热点）';
        } else {
            urlBox.className = 'url-list';
            urls.forEach(function (u) {
                var chip = document.createElement('span');
                chip.className = 'url-chip';
                var t = document.createElement('span');
                t.textContent = u;
                var b = document.createElement('button');
                b.className = 'copy-btn'; b.type = 'button'; b.textContent = '复制';
                b.onclick = function () { copyText(u); };
                if (fastBusy) { b.disabled = true; chip.style.opacity = '0.45'; }
                chip.appendChild(t); chip.appendChild(b);
                urlBox.appendChild(chip);
            });
        }
        var hint = $('guestsHint');
        var box = $('guests');
        box.innerHTML = '';
        if (!guests.length) {
            hint.textContent = '等待网页访客打开页面…（对方用浏览器打开上面的地址即可，无需安装 App）';
            return;
        }
        hint.textContent = fastBusy ? '快速传输进行中：网页访客已临时禁用，请先完成或断开热点互联' : ('有 ' + guests.length + ' 位网页访客在线 · 点「发送文件」直接发给他');
        guests.forEach(function (g) {
            var row = document.createElement('div');
            row.className = 'row-item';
            var avatar = document.createElement('div');
            avatar.className = 'avatar web'; avatar.textContent = '网';
            var left = document.createElement('div');
            left.className = 'row-main';
            var name = document.createElement('div');
            name.className = 'name'; name.textContent = g.name || '网页访客';
            var sub = document.createElement('div');
            sub.className = 'muted small'; sub.textContent = '网页访客 · 浏览器直连本机（需核对验证码）';
            left.appendChild(name); left.appendChild(sub);
            var btn = document.createElement('button');
            if (fastBusy) {
                btn.className = 'btn ghost small'; btn.textContent = '已禁用'; btn.disabled = true;
            } else {
                btn.className = 'btn primary small'; btn.textContent = '发送文件';
                btn.onclick = function () { sendingGuest = g; sendingPeer = null; var input = $('fileInput'); input.value = ''; input.click(); };
            }
            row.appendChild(avatar); row.appendChild(left); row.appendChild(btn);
            box.appendChild(row);
        });
    }

    function offerAllowedByChannel(o) {
        if (o.web) return activeChannel === 'guest';
        if (activeChannel === 'nearby') return true;
        if (activeChannel === 'fast') return !!(fastLinkPeerIp && o.addr === fastLinkPeerIp);
        return false;
    }

    function renderOffers() {
        var offers = state.offers || [];
        var overlay = $('offerOverlay');
        if (!offers.length) {
            if (!overlay.hidden) overlay.hidden = true;
            offerKey = '';
            return;
        }
        var o = offers[0];
        if (!offerAllowedByChannel(o)) {
            // Only the active channel may show/accept offers. The Rust daemon
            // enforces this too; this is a second safety net for a stale poll.
            overlay.hidden = true; offerKey = '';
            if (rejectedOfferId !== o.id) {
                rejectedOfferId = o.id;
                api('/api/respond', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id: o.id, accept: false }) }).catch(function () {});
            }
            return;
        }
        var key = o.id + '|' + o.sas;
        if (overlay.hidden || offerKey !== key) {
            offerKey = key;
            $('offerFrom').textContent = '来自「' + (o.from || '对方设备') + '」' + (o.addr ? '（' + o.addr + '）' : '') + (o.web ? ' · 网页访客' : '');
            $('offerName').textContent = o.name || 'file.bin';
            $('offerSize').textContent = fmtSize(o.size);
            $('offerSas').textContent = o.sasDisplay || o.sas || '';
            var offerKind = fileKind(o);
            var offerIcon = $('offerFileIcon');
            offerIcon.className = 'offer-file-icon ft-' + offerKind;
            offerIcon.innerHTML = fileKindSvg(offerKind);
            overlay.hidden = false;
        }
    }
    async function respond(id, accept) {
        $('offerOverlay').hidden = true;
        offerKey = '';
        fastInfo = null; fastFlow = null;
        try {
            await api('/api/respond', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id: id, accept: accept }) });
        } catch (e) { /* ignore */ }
        if (accept) { closeSubpages(); showTab('transfer'); }
        refresh();
    }
    $('acceptBtn').onclick = function () { if (state && state.offers && state.offers[0]) respond(state.offers[0].id, true); };
    $('rejectBtn').onclick = function () { if (state && state.offers && state.offers[0]) respond(state.offers[0].id, false); };

    var TRANSFER_ICONS = {
        send: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20V5"/><path d="m6.5 10.5 5.5-5.5 5.5 5.5"/></svg>',
        receive: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4v15"/><path d="m6.5 13.5 5.5 5.5 5.5-5.5"/></svg>',
        done: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12.5 4.6 4.6L19 7.4"/></svg>',
        waiting: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8.3"/><path d="M12 7.4v5l3.2 1.9"/></svg>',
        error: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8.5"/><path d="M12 7.5v5.5"/><circle cx="12" cy="16.3" r=".8" fill="currentColor" stroke="none"/></svg>',
        fast: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2 4.5 13.5H11L10 22l8.5-11.5H12z"/></svg>',
        link: '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.1.1l2-2a5 5 0 0 0-7.1-7.1l-1.1 1.1"/><path d="M14 11a5 5 0 0 0-7.1-.1l-2 2a5 5 0 0 0 7.1 7.1l1.1-1.1"/></svg>'
    };

    function renderProgress() {
        var p = state.progress || {};
        var card = $('transferCard'), idle = $('transferIdle');
        var stateName = p.state || 'idle';
        var fbNow = isFastBusy();
        if (fbNow !== lastFastBusyRendered) {
            lastFastBusyRendered = fbNow;
            if (state) { renderPeers(); renderGuestsAndUrls(); }
        }
        var isActiveState = (stateName === 'connecting' || stateName === 'waiting' || stateName === 'sending' || stateName === 'receiving' || stateName === 'received');
        if (isActiveState && lastActiveTransfer !== stateName) {
            var tp = $('tab-transfer');
            if (tp && tp.hidden) { closeSubpages(); showTab('transfer'); }
        }
        lastActiveTransfer = isActiveState ? stateName : '';

        function showTransfer(kind, kicker, name, sub, msg, opts) {
            opts = opts || {};
            card.hidden = false;
            if (idle) idle.hidden = true;
            card.className = 'card transfer-card is-' + kind;
            var iconEl = $('transferIcon');
            if (iconEl.getAttribute('data-icon') !== kind) {
                iconEl.setAttribute('data-icon', kind);
                iconEl.innerHTML = TRANSFER_ICONS[kind] || TRANSFER_ICONS.send;
            }
            $('transferKicker').textContent = kicker || '';
            $('transferName').textContent = name || '';
            $('transferSub').textContent = sub || '';
            $('transferSub').hidden = !sub;
            $('transferMsg').textContent = msg || '';
            $('transferMsg').hidden = !msg;
            var showProgress = !!opts.progress;
            $('transferProgress').hidden = !showProgress;
            if (showProgress) {
                var pct = Math.max(0, Math.min(100, Number(opts.pct) || 0));
                $('progressBar').style.width = pct + '%';
                $('transferPercent').textContent = pct + '%';
                $('transferBytes').textContent = opts.bytes || '';
            }
            $('transferSasWrap').hidden = !opts.code;
            $('sas').textContent = opts.code || '';
            if (opts.codeLabel) $('transferCodeLabel').textContent = opts.codeLabel;
            $('transferResult').hidden = !opts.result;
            $('transferResultText').textContent = opts.result || '';
            $('cancelBtn').hidden = !opts.cancel;
            $('fastLinkSendBtn').hidden = !opts.link;
            $('fastEndBtn').hidden = !opts.link;
        }

        if (fastInfo && fastInfo.active) {
            showTransfer('fast', '快速传输', fastInfo.text || '快速传输', '', fastInfo.msg || '', {
                progress: true, pct: fastInfo.pct || 0, bytes: '', link: !!fastLinkPeerIp
            });
            return;
        }
        if (stateName === 'idle') {
            if (fastLinkPeerIp) {
                var linkPeer = (fastLinkPeerName || fastLinkPeerIp) + '（' + fastLinkPeerIp + '）';
                showTransfer('link', '热点已互联', '任意一方都可以发送文件', '对方：' + linkPeer, '点击下方按钮选择文件，开始快速传输。', {
                    progress: true, pct: 100, bytes: '', link: true
                });
                return;
            }
            card.hidden = true; if (idle) idle.hidden = false;
            return;
        }

        var pct = 0, total = p.total || 0, sent = p.sent || 0;
        var kind = stateName, kicker = '', name = p.name || '文件', sub = '', msg = '', code = '', codeLabel = '', result = '';
        var showProgress = false, cancel = false, link = false;
        if (stateName === 'connecting') {
            kind = 'connecting'; kicker = '正在连接'; name = p.name || '对方设备'; msg = '正在建立加密连接…'; cancel = true;
        } else if (stateName === 'waiting') {
            kind = 'waiting'; kicker = '等待对方确认'; code = p.sasDisplay || p.sas || '';
            codeLabel = '验证码 · 让对方在接收窗口点「接收」';
            msg = '请让对方核对屏幕上的 6 位数字。'; cancel = true;
        } else if (stateName === 'sending') {
            kind = 'sending'; kicker = '正在发送'; pct = total > 0 ? Math.min(100, Math.round(sent * 100 / total)) : 100;
            sub = p.peer ? ('发送给 ' + p.peer) : ''; showProgress = true; cancel = true;
            code = p.sasDisplay || ''; codeLabel = '验证码 · 请让对方核对';
            msg = p.sasDisplay ? '加密直传中，请让对方核对验证码。' : '加密直传中…';
        } else if (stateName === 'receiving') {
            kind = 'receiving'; kicker = '正在接收'; pct = total > 0 ? Math.min(100, Math.round(sent * 100 / total)) : 0;
            sub = '来自 ' + (p.from || '对方设备'); showProgress = true; cancel = true; msg = '正在保存到本机…';
            code = p.sasDisplay || ''; codeLabel = '验证码 · 双方屏幕应一致';
        } else if (stateName === 'received') {
            kind = 'done'; kicker = '接收完成'; pct = 100; showProgress = true;
            sub = '来自 ' + (p.from || '对方设备'); result = '已接收'; msg = fmtSize(total) + ' · 已保存到本机';
        } else if (stateName === 'done') {
            kind = 'done'; kicker = '发送完成'; pct = 100; showProgress = true;
            result = '已送达'; msg = fmtSize(total) + ' · 已由对方确认收到';
        } else if (stateName === 'error') {
            kind = 'error'; kicker = (p.error === '已取消' ? '已取消' : '传输失败'); name = p.name || '传输';
            msg = (p.error === '已取消' ? '已取消本次传输。' : (p.error || '请重试。'));
        }
        var linkOpen = !!fastLinkPeerIp;
        link = linkOpen && !(stateName === 'connecting' || stateName === 'waiting' || stateName === 'sending' || stateName === 'receiving');
        var bytes = '';
        if (showProgress) {
            bytes = total > 0 ? (fmtSize(sent) + ' / ' + fmtSize(total)) : '';
            if (stateName === 'done' || stateName === 'received') bytes = total > 0 ? fmtSize(total) : '';
        }
        showTransfer(kind, kicker, name, sub, msg, {
            progress: showProgress, pct: pct, bytes: bytes, code: code, codeLabel: codeLabel,
            result: result, cancel: cancel, link: link
        });
        if ((stateName === 'received' || stateName === 'done' || stateName === 'error') && !linkOpen
                && window.LanApp && window.LanApp.stopHotspot) {
            try { window.LanApp.stopHotspot(); } catch (e) { /* ignore */ }
        }
    }

    function isImageItem(it) {
        var lower = (it.name || '').toLowerCase();
        return /\.(jpe?g|png|gif|webp|bmp|svg)$/.test(lower) || String(it.mime || '').indexOf('image/') === 0;
    }

    function isFastBusy() {
        return !!(fastFlow || fastLinkPeerIp || (fastInfo && fastInfo.active) || nativeSendStopHotspot);
    }

    function openPreview(it) {
        if (!it.path) { toast('该记录没有可预览的本地副本'); return; }
        if (String(it.path).indexOf('content://') === 0) { openSourceFile(it); return; }
        var body = $('previewBody'), actions = $('previewActions');
        $('previewTitle').textContent = it.name || '文件预览';
        body.innerHTML = ''; actions.innerHTML = '';
        var lower = (it.name || '').toLowerCase();
        var mime = String(it.mime || '');
        var url = '/api/file?id=' + encodeURIComponent(it.id);
        function addOpenActions() {
            if (window.LanApp && window.LanApp.openFile) {
                var b = document.createElement('button');
                b.className = 'btn primary'; b.type = 'button'; b.textContent = '用其他应用打开';
                b.onclick = function () { try { window.LanApp.openFile(it.path, mime); } catch (e) { toast('无法打开：' + e); } };
                actions.appendChild(b);
            }
            var a = document.createElement('a');
            a.className = 'btn ghost link-btn-box';
            a.href = url; a.target = '_blank'; a.rel = 'noopener'; a.textContent = '下载原文件';
            actions.appendChild(a);
        }
        if (isImageItem(it)) {
            var img = document.createElement('img');
            img.className = 'preview-img'; img.src = url; img.alt = it.name || 'photo';
            body.appendChild(img);
            addOpenActions();
        } else if (/\.(mp4|m4v|webm|3gp|mkv)$/.test(lower) || mime.indexOf('video/') === 0) {
            var v = document.createElement('video');
            v.className = 'preview-media'; v.controls = true; v.autoplay = true;
            v.setAttribute('playsinline', ''); v.setAttribute('webkit-playsinline', ''); v.src = url;
            body.appendChild(v);
            addOpenActions();
        } else if (/\.(mp3|m4a|aac|ogg|oga|wav|flac)$/.test(lower) || mime.indexOf('audio/') === 0) {
            var au = document.createElement('audio');
            au.controls = true; au.autoplay = true; au.src = url; au.style.width = '100%';
            body.appendChild(au);
            addOpenActions();
        } else if (/\.(txt|log|md|json|csv|xml)$/.test(lower) || mime.indexOf('text/') === 0) {
            body.innerHTML = '<div class="muted">加载中…</div>';
            fetch(url).then(function (r) { if (!r.ok) throw new Error('HTTP ' + r.status); return r.text(); })
                .then(function (t) {
                    var pre = document.createElement('pre');
                    pre.className = 'preview-text'; pre.textContent = t.slice(0, 200000);
                    body.innerHTML = ''; body.appendChild(pre);
                }).catch(function (e) { body.innerHTML = '<div class="muted">读取失败：' + e + '</div>'; });
            addOpenActions();
        } else {
            var info = document.createElement('div');
            info.className = 'empty-state';
            info.innerHTML = '<div class="empty-ico">📄</div>该文件类型不支持在应用内预览<br><span class="muted">请点列表右侧的文件夹图标打开</span>';
            body.appendChild(info);
            addOpenActions();
        }
        $('previewOverlay').hidden = false;
    }
    $('previewClose').onclick = function () {
        $('previewOverlay').hidden = true;
        $('previewBody').innerHTML = '';
        $('previewActions').innerHTML = '';
    };

    var FOLDER_SVG = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h5l2 2.5h7a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>';
    function fileKind(it) {
        var n = (it.name || '').toLowerCase();
        var m = String(it.mime || '');
        if (isImageItem(it)) return 'image';
        if (/\.(mp4|m4v|webm|3gp|mkv|avi|mov)$/.test(n) || m.indexOf('video/') === 0) return 'video';
        if (/\.(mp3|m4a|aac|ogg|oga|wav|flac)$/.test(n) || m.indexOf('audio/') === 0) return 'audio';
        if (/\.(apk|xapk)$/.test(n) || m.indexOf('android.package') >= 0) return 'apk';
        if (/\.(pdf)$/.test(n)) return 'pdf';
        if (/\.(zip|rar|7z|tar|gz)$/.test(n)) return 'zip';
        if (/\.(txt|log|md|json|csv|xml)$/.test(n) || m.indexOf('text/') === 0) return 'text';
        if (/\.(doc|docx|xls|xlsx|ppt|pptx)$/.test(n)) return 'doc';
        return 'file';
    }
    function fileKindSvg(kind) {
        if (kind === 'apk') {
            return '<svg viewBox="0 0 24 24" fill="currentColor"><path d="M5.5 10.8a6.5 6.5 0 0 1 13 0v4.4a3.3 3.3 0 0 1-3.3 3.3H8.8a3.3 3.3 0 0 1-3.3-3.3z"/><path d="M8.2 7.3 6.9 5.1M15.8 7.3l1.3-2.2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" fill="none"/><circle cx="9.6" cy="11.4" r="1" fill="#fff"/><circle cx="14.4" cy="11.4" r="1" fill="#fff"/></svg>';
        }
        if (kind === 'image') {
            return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="4.5" width="17" height="15" rx="3"/><circle cx="8.5" cy="9.5" r="1.4" fill="currentColor" stroke="none"/><path d="m4.5 17 4.6-4.5 3.1 3 2.2-2.1 5.1 5"/></svg>';
        }
        if (kind === 'video') {
            return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="5" width="18" height="14" rx="3"/><path d="M10 9.5v5l4.3-2.5z" fill="currentColor" stroke="none"/></svg>';
        }
        if (kind === 'audio') {
            return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9 17V6l10-2v11"/><circle cx="6.5" cy="17" r="2.5"/><circle cx="16.5" cy="15" r="2.5"/></svg>';
        }
        if (kind === 'zip') {
            return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="3" width="16" height="18" rx="2.5"/><path d="M10 3v4h4V3M10 9h4M10 12h4M10 15h4"/></svg>';
        }
        return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/><path d="M9 13h6M9 17h4"/></svg>';
    }
    function fileIconEl(it) {
        var kind = fileKind(it);
        if (kind === 'image' && it.path && String(it.path).indexOf('content://') !== 0) {
            var img = document.createElement('img');
            img.className = 'ft-thumb';
            img.src = '/api/file?id=' + encodeURIComponent(it.id);
            img.alt = '';
            return img;
        }
        var box = document.createElement('div');
        box.className = 'ft-icon ft-' + kind;
        box.innerHTML = fileKindSvg(kind);
        return box;
    }
    function openExternal(it) {
        if (!it.path) { toast('该记录没有可打开的本地副本'); return; }
        if (String(it.path).indexOf('content://') === 0) { openSourceFile(it); return; }
        if (window.LanApp && window.LanApp.openFile) {
            try { window.LanApp.openFile(it.path, it.mime || ''); return; } catch (e) { /* fall through */ }
        }
        window.open('/api/file?id=' + encodeURIComponent(it.id), '_blank');
    }
    function openSourceFile(it) {
        if (window.LanApp && window.LanApp.openSourceUri) {
            try { window.LanApp.openSourceUri(it.path, it.mime || ''); return; }
            catch (e) { toast('无法打开原文件：' + e); return; }
        }
        toast('原文件只能在 Android App 中打开');
    }
    function recordBlock(it) {
        var canOpen = !!it.path;
        var wrap = document.createElement('div');
        wrap.className = 'record-block';
        var when = document.createElement('div');
        when.className = 'record-when'; when.textContent = fmtDateTime(it.time);
        wrap.appendChild(when);
        var row = document.createElement('div');
        row.className = 'record-row' + (canOpen ? ' clickable' : '');
        if (canOpen) row.onclick = function () { openPreview(it); };
        row.appendChild(fileIconEl(it));
        var info = document.createElement('div');
        info.className = 'rec-info';
        var nm = document.createElement('div');
        nm.className = 'rec-name'; nm.textContent = it.name || 'file'; nm.title = it.name || 'file';
        var meta = document.createElement('div');
        meta.className = 'rec-meta';
        meta.textContent = fmtSize(it.size) + '  |  ' + (it.direction === 'sent'
            ? ('发送给 ' + (it.peer || '未知设备'))
            : ('来自 ' + (it.peer || '未知设备')));
        if (!it.ok) meta.textContent += '  ·  失败' + (it.error ? ('：' + it.error) : '');
        meta.title = meta.textContent;
        info.appendChild(nm); info.appendChild(meta);
        row.appendChild(info);
        var folder = document.createElement('button');
        folder.className = 'rec-folder'; folder.type = 'button'; folder.innerHTML = FOLDER_SVG;
        folder.title = canOpen ? '用其他应用打开' : '无本机副本';
        folder.onclick = function (ev) {
            if (ev && ev.stopPropagation) ev.stopPropagation();
            openExternal(it);
        };
        row.appendChild(folder);
        wrap.appendChild(row);
        return wrap;
    }
    function renderRecentHistory() {
        var box = $('recentList');
        if (!box) return;
        box.innerHTML = '';
        if (!historyItems.length) {
            var em = document.createElement('div'); em.className = 'muted'; em.textContent = '暂无传输记录'; box.appendChild(em); return;
        }
        historyItems.slice(0, 5).forEach(function (it) { box.appendChild(recordBlock(it)); });
    }
    var historyDir = 'received';
    function renderHistoryTab() {
        var box = $('historyList');
        if (!box) return;
        box.innerHTML = '';
        var items = historyItems.filter(function (it) { return it.direction === historyDir; });
        if (!items.length) {
            var em = document.createElement('div'); em.className = 'empty-state';
            em.textContent = historyDir === 'sent' ? '还没有发送记录' : '还没有接收记录';
            box.appendChild(em); return;
        }
        items.forEach(function (it) { box.appendChild(recordBlock(it)); });
    }
    (function () {
        var segs = document.querySelectorAll('.seg-btn');
        for (var i = 0; i < segs.length; i++) {
            (function (btn) {
                btn.onclick = function () {
                    historyDir = btn.getAttribute('data-dir') || 'received';
                    for (var j = 0; j < segs.length; j++) {
                        segs[j].className = 'seg-btn' + (segs[j].getAttribute('data-dir') === historyDir ? ' active' : '');
                    }
                    renderHistoryTab();
                };
            })(segs[i]);
        }
    })();
    $('historyClear').onclick = function () {
        api('/api/history/clear', { method: 'POST' }).then(function () { historyItems = []; historyAt = 0; renderStats(); renderRecentHistory(); renderHistoryTab(); toast('历史已清空'); }).catch(function () {});
    };

    // Android can hand the picked file's descriptor straight to the Rust
    // engine: the source is read and encrypted directly onto the LAN socket,
    // without WebView first uploading the whole file to the localhost daemon.
    // Returns false when the bridge is unavailable / cannot open the URI, so
    // the caller falls back to the regular HTTP upload path.
    function startNativeSend(host, port, file, peerName, stopHotspotAfter) {
        if (!file || !window.LanApp || typeof window.LanApp.sendPickedFile !== 'function') return false;
        var started = false;
        try {
            started = window.LanApp.sendPickedFile(String(host), Number(port) || 47900,
                file.name || 'file.bin', Number(file.size) || 0, String(peerName || host));
        } catch (e) { started = false; }
        if (started) {
            nativeSendStopHotspot = !!stopHotspotAfter;
            historyAt = 0;
            refresh();
        }
        return started;
    }
    window.onNativeSendDone = function (str) {
        var o = null;
        try { o = JSON.parse(str); } catch (e) { /* ignore */ }
        var stop = nativeSendStopHotspot;
        nativeSendStopHotspot = false;
        historyAt = 0;
        refresh();
        if (stop && window.LanApp && window.LanApp.stopHotspot) {
            try { window.LanApp.stopHotspot(); } catch (e) { /* ignore */ }
        }
        if (stop && !fastLinkPeerIp) setChannel('idle');
        if (o && !o.ok && o.error !== '已取消') toast('发送失败：' + (o.error || '未知错误'));
    };

    $('fileInput').onchange = async function () {
        var f = this.files && this.files[0];
        if (!f) return;
        var wasManual = manualFast; manualFast = false;
        var linkSending = fastLinkSending; fastLinkSending = false;
        if (linkSending && fastLinkPeerIp) {
            if (activeChannel !== 'fast') {
                toast('当前页面不允许快速传输，请进入「快速传输」页面后再发送');
                return;
            }
            var linkHost = fastLinkPeerIp, linkName = fastLinkPeerName || linkHost;
            fastInfo = null;
            showTab('transfer');
            if (startNativeSend(linkHost, 47900, f, linkName, false)) return;
            try {
                await fetch('/api/send?host=' + encodeURIComponent(linkHost) + '&port=47900&name=' + encodeURIComponent(f.name)
                    + '&peer=' + encodeURIComponent(linkName), { method: 'POST', body: f });
            } catch (e) { toast('快速传输失败：' + e); }
            historyAt = 0; refresh();
            return;
        }
        var guest = sendingGuest, peer = sendingPeer;
        sendingGuest = null; sendingPeer = null;
        try {
            if (guest) {
                if (activeChannel !== 'guest') {
                    toast('当前页面不允许向网页访客发送，请进入「网页访客」页面');
                    return;
                }
                await fetch('/api/guest/share?guestId=' + encodeURIComponent(guest.id) + '&name=' + encodeURIComponent(f.name), { method: 'POST', body: f });
                closeSubpages();
                if (typeof showTab === 'function') showTab('transfer');
            } else if (peer) {
                if (wasManual) {
                    if (window.LanApp && window.LanApp.startHotspot && window.LanApp.joinHotspot) {
                        startFastSend(f, peer);
                        return;
                    }
                    toast('快速传输仅限 App 使用，网页端请使用普通发送');
                    return;
                }
                if (f.size > 500 * 1024 * 1024 && window.LanApp && window.LanApp.startHotspot && window.LanApp.joinHotspot) {
                    startFastSend(f, peer);
                    return;
                }
                if (activeChannel !== 'nearby') {
                    toast('当前页面不允许向附近的设备发送，请进入「附近的设备」页面');
                    return;
                }
                closeSubpages();
                if (typeof showTab === 'function') showTab('transfer');
                if (startNativeSend(peer.host, peer.port, f, peer.name || peer.host, false)) return;
                await fetch('/api/send?host=' + encodeURIComponent(peer.host) + '&port=' + peer.port
                    + '&name=' + encodeURIComponent(f.name) + '&peer=' + encodeURIComponent(peer.name || peer.host), { method: 'POST', body: f });
            }
        } catch (e) { toast('发送请求失败：' + e); }
        historyAt = 0;
        refresh();
    };
    $('scanBtn').onclick = async function () {
        $('peersHint').textContent = '正在扫描…';
        try { await api('/api/scan', { method: 'POST' }); } catch (e) { /* ignore */ }
        setTimeout(refresh, 700);
        setTimeout(refresh, 1500);
    };
    $('cancelBtn').onclick = function () {
        api('/api/cancel', { method: 'POST' }).then(function () { refresh(); }).catch(function () {});
    };

    // ---------------------------------------------------------------- settings / update
    function getAppVersion() {
        try {
            if (window.LanApp && window.LanApp.getVersion) return window.LanApp.getVersion() || '';
        } catch (e) { /* browser / PC: no native bridge */ }
        return '';
    }
    function compareVer(a, b) {
        var pa = String(a || '').replace(/^[vV]/, '').split('.');
        var pb = String(b || '').replace(/^[vV]/, '').split('.');
        var n = Math.max(pa.length, pb.length);
        for (var i = 0; i < n; i++) {
            var x = parseInt(pa[i] || '0', 10) || 0;
            var y = parseInt(pb[i] || '0', 10) || 0;
            if (x !== y) return x < y ? -1 : 1;
        }
        return 0;
    }
    function formatReleaseNotes(raw) {
        var text = String(raw || '').replace(/\r\n/g, '\n').trim();
        if (!text) return '作者暂未填写更新说明';
        var lines = text.split('\n'), out = [];
        for (var i = 0; i < lines.length; i++) {
            var line = lines[i].replace(/\s+$/, '');
            var t = line.replace(/^\s+/, '');
            if (/^#{1,6}\s+/.test(t)) out.push(t.replace(/^#{1,6}\s+/, ''));
            else if (/^[-*]\s+/.test(t)) out.push('• ' + t.replace(/^[-*]\s+/, ''));
            else out.push(line);
        }
        return out.join('\n').replace(/\*\*(.+?)\*\*/g, '$1').replace(/`([^`]+)`/g, '$1').trim() || '作者暂未填写更新说明';
    }
    function initSettings() {
        currentVersion = getAppVersion();
        $('aboutVersion').textContent = currentVersion ? ('v' + currentVersion) : 'Rust 内核';
        $('updateCurrent').textContent = '当前版本：' + (currentVersion ? ('v' + currentVersion) : '网页 / 电脑端（版本见电脑包）');
        var us = $('updateSub'); if (us) us.textContent = '当前 ' + (currentVersion ? ('v' + currentVersion) : '开发版') + ' · 点击检查更新';
        var ab = $('aboutSub'); if (ab) ab.textContent = '版本 ' + (currentVersion ? ('v' + currentVersion) : '开发版') + ' · 本机数据说明';
        loadSaveLocation();
    }
    var saveLocation = { mode: 'downloads', label: '下载 / lan-projects' };
    function loadSaveLocation() {
        if (window.LanApp && window.LanApp.getSaveLocation) {
            try {
                var o = JSON.parse(window.LanApp.getSaveLocation());
                if (o && o.label) saveLocation = o;
            } catch (e) { /* ignore */ }
        } else if (historySaveDir) {
            saveLocation = { mode: 'path', label: historySaveDir };
        }
        renderSaveLocation();
    }
    function renderSaveLocation() {
        var sub = $('saveLocationSub'), cur = $('saveSheetCurrent');
        if (sub) sub.textContent = saveLocation.label + ' · 点按更改';
        if (cur) cur.textContent = saveLocation.label;
    }
    window.onSaveLocation = function (str) {
        try {
            var o = JSON.parse(str);
            if (o && o.error) { toast(o.error); return; }
            if (o && o.label) { saveLocation = o; renderSaveLocation(); toast('保存位置已更新：' + o.label); }
        } catch (e) { /* ignore */ }
    };
    function checkUpdate() {
        updateInfo = null;
        updateDownloading = false;
        $('updateOverlay').hidden = true;
        var st = $('updateStatus');
        st.style.color = '#546e7a';
        st.textContent = '正在检查更新…';
        $('checkUpdateBtn').disabled = true;
        if (window.LanApp && window.LanApp.checkUpdate) {
            try { window.LanApp.checkUpdate(); return; } catch (e) { /* fall through */ }
        }
        fetch('https://api.github.com/repos/jidanbings/lan-projects/releases/latest', { cache: 'no-store', headers: { Accept: 'application/vnd.github+json' } })
            .then(function (r) { if (!r.ok) throw new Error('HTTP ' + r.status); return r.json(); })
            .then(function (rel) {
                var current = currentVersion || '';
                var tag = rel.tag_name || '';
                var newer = !current || compareVer(tag, current) > 0;
                var assets = rel.assets || [], apk = '', apkApi = '', apkDigest = '';
                for (var k = 0; k < assets.length; k++) {
                    if (/\.apk$/.test(assets[k].name || '')) {
                        apk = assets[k].browser_download_url || '';
                        apkApi = assets[k].url || '';
                        apkDigest = assets[k].digest || '';
                        break;
                    }
                }
                window.onUpdateInfo(JSON.stringify({
                    ok: true,
                    latest: tag,
                    name: rel.name || tag,
                    notes: rel.body || '',
                    htmlUrl: rel.html_url || '',
                    apkUrl: apk, apkApiUrl: apkApi, digest: apkDigest, newer: newer, current: current
                }));
            })
            .catch(function (e) { window.onUpdateInfo(JSON.stringify({ ok: false, error: String((e && e.message) || e) })); });
    }
    window.onUpdateInfo = function (str) {
        var info;
        try { info = JSON.parse(str); } catch (e) { return; }
        $('checkUpdateBtn').disabled = false;
        var st = $('updateStatus');
        if (!info.ok) { st.style.color = '#c62828'; st.textContent = '检查更新失败：' + (info.error || '网络不可用'); return; }
        updateInfo = info;
        if (info.current) $('updateCurrent').textContent = '当前版本：v' + info.current;
        st.style.color = '#546e7a'; st.textContent = '';
        var newer = !!info.newer;
        $('updateDialogTitle').textContent = newer
            ? ('发现新版本 ' + (info.latest || info.name || ''))
            : ('已是最新版本' + (info.latest ? ' · ' + info.latest : ''));
        $('updateDialogMeta').textContent = newer
            ? ('当前 v' + (info.current || '') + ' → 最新 ' + (info.latest || ''))
            : '当前版本 v' + (info.current || '');
        $('updateDialogNotes').textContent = formatReleaseNotes(info.notes);
        $('updatePageLink').href = info.htmlUrl || 'https://github.com/jidanbings/lan-projects/releases/latest';
        var canDownload = newer && info.apkUrl && window.LanApp && window.LanApp.downloadUpdate;
        $('updateDialogDownloadBtn').hidden = !canDownload;
        $('updateDialogDownloadBtn').disabled = false;
        $('updateDialogDownloadBtn').textContent = '下载并安装';
        $('updateDialogCancelBtn').textContent = newer ? '稍后' : '关闭';
        $('updateDialogCancelBtn').disabled = false;
        $('updateDialogClose').disabled = false;
        $('updateProgressWrap').hidden = true;
        $('updateProgressBar').style.width = '0%';
        $('updateProgressText').textContent = '';
        updateDownloading = false;
        updatePaused = false;
        updatePausing = false;
        $('updateOverlay').hidden = false;
    };
    window.onUpdateStatus = function (str) {
        var s;
        try { s = JSON.parse(str); } catch (e) { return; }
        if (!updateInfo) return;
        var wrap = $('updateProgressWrap'), bar = $('updateProgressBar'), txt = $('updateProgressText');
        var dlBtn = $('updateDialogDownloadBtn');
        wrap.hidden = false;
        txt.textContent = s.text || '';
        if (s.stage === 'downloading') {
            updateDownloading = true;
            updatePaused = false;
            if (typeof s.percent === 'number' && s.percent >= 0) {
                bar.style.width = Math.max(0, Math.min(100, s.percent)) + '%';
            }
            txt.style.color = '#4f46e5';
            if (!updatePausing) {
                dlBtn.disabled = false;
                dlBtn.textContent = '暂停下载';
                $('updateDialogClose').disabled = true;
                $('updateDialogCancelBtn').disabled = true;
            }
        } else if (s.stage === 'paused') {
            updateDownloading = false;
            updatePausing = false;
            updatePaused = true;
            txt.style.color = '#6b7280';
            dlBtn.disabled = false;
            dlBtn.textContent = '继续下载';
            $('updateDialogClose').disabled = false;
            $('updateDialogCancelBtn').disabled = false;
            $('updateDialogCancelBtn').textContent = '关闭';
        } else if (s.stage === 'install') {
            updateDownloading = false;
            updatePausing = false;
            updatePaused = false;
            bar.style.width = '100%';
            txt.style.color = '#059669';
            dlBtn.disabled = true;
            dlBtn.textContent = '下载完成';
            $('updateDialogClose').disabled = false;
            $('updateDialogCancelBtn').disabled = false;
            $('updateDialogCancelBtn').textContent = '关闭';
        } else if (s.stage === 'need-permission') {
            updateDownloading = false;
            updatePausing = false;
            updatePaused = false;
            txt.style.color = '#b45309';
            dlBtn.disabled = false;
            dlBtn.textContent = '继续安装';
            $('updateDialogClose').disabled = false;
            $('updateDialogCancelBtn').disabled = false;
        } else if (s.stage === 'error') {
            updateDownloading = false;
            updatePausing = false;
            updatePaused = false;
            txt.style.color = '#c62828';
            dlBtn.disabled = false;
            dlBtn.textContent = '重试下载';
            $('updateDialogClose').disabled = false;
            $('updateDialogCancelBtn').disabled = false;
        } else {
            txt.style.color = '#4f46e5';
        }
    };
    $('checkUpdateBtn').onclick = checkUpdate;
    $('updateDialogDownloadBtn').onclick = function () {
        if (!updateInfo) return;
        var dlBtn = this;
        if (updateDownloading && !updatePausing) {
            updatePausing = true;
            dlBtn.disabled = true;
            dlBtn.textContent = '正在暂停…';
            try {
                if (window.LanApp && window.LanApp.pauseUpdate) window.LanApp.pauseUpdate();
                else throw new Error('当前版本不支持暂停');
            } catch (e) {
                updatePausing = false;
                dlBtn.disabled = false;
                dlBtn.textContent = '暂停下载';
                toast('暂停失败：' + e);
            }
            return;
        }
        if (updateInfo && updateInfo.apkUrl && window.LanApp && window.LanApp.downloadUpdate) {
            updateDownloading = true;
            updatePausing = false;
            updatePaused = false;
            dlBtn.disabled = true;
            dlBtn.textContent = '准备下载…';
            $('updateDialogClose').disabled = true;
            $('updateDialogCancelBtn').disabled = true;
            $('updateProgressWrap').hidden = false;
            $('updateProgressBar').style.width = '0%';
            $('updateProgressText').style.color = '#4f46e5';
            $('updateProgressText').textContent = '准备下载更新…';
            try {
                window.LanApp.downloadUpdate(updateInfo.apkUrl, updateInfo.latest,
                    updateInfo.apkApiUrl || '', updateInfo.digest || '');
            } catch (e) {
                updateDownloading = false;
                updatePausing = false;
                dlBtn.disabled = false;
                dlBtn.textContent = '重试下载';
                $('updateDialogClose').disabled = false;
                $('updateDialogCancelBtn').disabled = false;
                $('updateProgressText').style.color = '#c62828';
                $('updateProgressText').textContent = '下载失败：' + e;
            }
        }
    };
    function closeUpdateDialog() {
        if (updateDownloading || updatePausing) return;
        $('updateOverlay').hidden = true;
    }
    $('updateDialogClose').onclick = closeUpdateDialog;
    $('updateDialogCancelBtn').onclick = closeUpdateDialog;
    $('rowSaveLocation').onclick = function () { loadSaveLocation(); $('saveSheetOverlay').hidden = false; };
    $('saveSheetClose').onclick = function () { $('saveSheetOverlay').hidden = true; };
    $('saveChooseBtn').onclick = function () {
        if (window.LanApp && window.LanApp.chooseSaveLocation) window.LanApp.chooseSaveLocation();
        else toast('电脑 / 网页端：启动 lanp.exe 时用 --save-dir 指定保存目录');
    };
    $('saveResetBtn').onclick = function () {
        if (window.LanApp && window.LanApp.resetSaveLocation) window.LanApp.resetSaveLocation();
        else toast('电脑 / 网页端默认保存在 lan-projects-received');
    };
    $('rowUpdate').onclick = function () { initSettings(); $('subpageUpdate').hidden = false; subpageUpdateScroll(); };
    $('updateBack').onclick = function () { $('subpageUpdate').hidden = true; };
    $('rowAbout').onclick = function () { initSettings(); $('subpageAbout').hidden = false; subpageUpdateScroll(); };
    $('aboutBack').onclick = function () { $('subpageAbout').hidden = true; };
    (function () {
        var gl = $('githubLink');
        if (gl) gl.onclick = function (e) {
            if (window.LanApp && window.LanApp.openUrl) {
                e.preventDefault();
                try { window.LanApp.openUrl(this.getAttribute('href')); } catch (err) { /* ignore */ }
            }
        };
        var ul = $('updatePageLink');
        if (ul) ul.onclick = function (e) {
            if (window.LanApp && window.LanApp.openUrl) {
                e.preventDefault();
                try { window.LanApp.openUrl(this.href); } catch (err) { /* ignore */ }
            }
        };
    })();
    function subpageUpdateScroll() { try { window.scrollTo(0, 0); } catch (e) { /* ignore */ } }

    // ------------------------------------------------ 快速传输（>500MB 热点直连）
    function fastLanHost() {
        try {
            var urls = state.lanUrls || [];
            for (var i = 0; i < urls.length; i++) {
                var m = /^https?:\/\/([^\/:]+)/.exec(urls[i]);
                if (m && m[1] !== '127.0.0.1' && m[1] !== 'localhost') return m[1];
            }
        } catch (e) { /* ignore */ }
        return '';
    }
    function sendFastCommand(host, obj) {
        if (!host) return Promise.resolve();
        return fetch('http://' + host + ':37100/api/guest/fast/command', {
            method: 'POST', headers: { 'Content-Type': 'text/plain;charset=UTF-8' }, body: JSON.stringify(obj)
        }).catch(function () {});
    }
    // The host may temporarily lose its router WiFi right after starting the
    // local-only hotspot; keep retrying the hand-off command for a while so
    // the other phone still receives it when the host stays / comes back online.
    function sendFastCommandRetry(host, obj, left, done) {
        if (!host || left < 0) { if (done) done(false); return; }
        fetch('http://' + host + ':37100/api/guest/fast/command', {
            method: 'POST', headers: { 'Content-Type': 'text/plain;charset=UTF-8' }, body: JSON.stringify(obj)
        }).then(function (r) {
            if (!r.ok) throw new Error('HTTP ' + r.status);
            if (done) done(true);
        }).catch(function () {
            setTimeout(function () { sendFastCommandRetry(host, obj, left - 1, done); }, 900);
        });
    }
    function useHostHotspotNetwork() {
        try {
            if (window.LanApp && window.LanApp.useHotspotNetwork) window.LanApp.useHotspotNetwork();
        } catch (e) { /* ignore */ }
    }
    function currentLanPeerHost(flow) {
        if (!flow) return '';
        var pname = flow.peerName || (flow.peer && flow.peer.name) || '';
        var peers = state ? (state.peers || []) : [];
        for (var i = 0; i < peers.length; i++) {
            if (peers[i].host && (!pname || peers[i].name === pname)) return peers[i].host;
        }
        if (flow.peer && flow.peer.host) return flow.peer.host;
        return flow.peerHost || '';
    }
    // Hotspot start can fail because Android/system tethering is already active
    // (ERROR_INCOMPATIBLE_MODE = 3), or because the device rejects that band.
    // If both phones are already on the same WiFi, use that network directly
    // instead of showing an error and dead-ending the flow.
    function fallbackFastToCurrentLan(reasonText, notifyPeer) {
        var flow = fastFlow;
        if (!flow) return false;
        var target = currentLanPeerHost(flow);
        if (!target) return false;
        setChannel('fast', target);
        var pname = flow.peerName || (flow.peer && flow.peer.name) || target;
        if (notifyPeer !== false) {
            sendFastCommandRetry(target, {
                cmd: 'lan_ready', id: String(flow.cmdId || ('lan-' + Date.now())) + '-lan',
                from: (state && state.device) || ''
            }, 2);
        }
        if (flow.file && flow.role === 'sender') {
            beginFastSend(target);
            return true;
        }
        fastFlow = null;
        fastLinkPeerIp = target;
        fastLinkPeerName = pname;
        fastInfo = { active: true, pct: 0, text: '已通过当前 WiFi 直连 ✓ 任意一方都可以发送文件',
            msg: '对方：' + pname + '（' + target + '）' + (reasonText ? ' · ' + reasonText : '') };
        renderProgress();
        if (reasonText) toast('热点无法开启，已改用当前 WiFi 直连');
        if (flow.role === 'sender') setTimeout(pickFastLinkedFile, 350);
        return true;
    }
    function fastFail(msg) {
        var flow = fastFlow;
        fastFlow = null; fastInfo = null;
        setChannel('idle');
        toast('快速传输失败：' + (msg || '未知错误'));
        renderProgress();
        try { if (window.LanApp && window.LanApp.stopHotspot) window.LanApp.stopHotspot(); } catch (e) { /* ignore */ }
        if (flow && flow.role === 'sender' && flow.file && flow.peer) {
            fetch('/api/send?host=' + encodeURIComponent(flow.peer.host) + '&port=' + flow.peer.port
                + '&name=' + encodeURIComponent(flow.file.name) + '&peer=' + encodeURIComponent(flow.peer.name || flow.peer.host),
                { method: 'POST', body: flow.file }).catch(function () {});
        }
    }
    function startFastSend(file, peer) {
        var myScore = Number(state.score || 0);
        try { if (window.LanApp && LanApp.getDeviceScore) myScore = Math.max(myScore, Number(LanApp.getDeviceScore()) || 0); } catch (e) {}
        var iAmHost = myScore >= Number(peer.score || 0);
        var cmdId = 'fast-' + Date.now() + '-' + Math.floor(Math.random() * 10000);
        fastFlow = { role: 'sender', iAmHost: iAmHost, cmdId: cmdId, file: file, peer: peer };
        fastInfo = { active: true, pct: 0, text: '快速传输：正在准备手机热点…', msg: iAmHost ? '本机更优，将由本机开启热点' : '对方更优，将请对方开启热点' };
        setChannel('fast', (peer && peer.host) || '');
        closeSubpages(); showTab('transfer'); renderProgress();
        if (iAmHost) {
            try { window.LanApp.startHotspot(); } catch (e) { fastFail(e); }
        } else {
            sendFastCommandRetry(peer.host, { cmd: 'need_hotspot', id: cmdId, reply_host: fastLanHost(), from: state.device }, 3);
        }
    }
    window.onHotspot = function (str) {
        var o; try { o = JSON.parse(str); } catch (e) { return; }
        if (!fastFlow) return;
        if (!o.ok) {
            if (fallbackFastToCurrentLan(o.error || '热点启动失败')) return;
            fastFail(o.error || '热点启动失败'); return;
        }
        var hostIp = '192.168.43.1';
        try { if (window.LanApp && LanApp.getHotspotIp) { var lip = LanApp.getHotspotIp(); if (lip) hostIp = lip; } } catch (e) {}
        fastFlow.hostIp = hostIp;
        var bandLabel = o.band ? ('（' + o.band + '）') : '';
        var passLabel = o.pass ? ('密码：' + o.pass) : '无需密码';
        if (fastFlow.role === 'sender' && fastFlow.iAmHost) {
            fastInfo = { active: true, pct: 0, text: '热点已开启' + bandLabel + '：' + o.ssid,
                msg: passLabel + ' · 在另一台手机的 WiFi 设置里连接这个热点；连上并打开 App 后会自动继续传输。网页访客连上后在浏览器打开 http://' + hostIp + ':37100/' };
            renderProgress();
            sendFastCommandRetry(fastFlow.peer.host, { cmd: 'join_hotspot', id: fastFlow.cmdId, ssid: o.ssid, pass: o.pass, host_ip: hostIp, from: state.device }, 12, function () {
                useHostHotspotNetwork();
            });
        } else if (fastFlow.role === 'receiver' && fastFlow.iAmHost) {
            fastInfo = { active: true, pct: 0, text: '热点已开启' + bandLabel + '：' + o.ssid,
                msg: passLabel + ' · 在发送方手机的 WiFi 设置里连接这个热点；连上并打开 App 后会自动继续传输。网页访客连上后在浏览器打开 http://' + hostIp + ':37100/' };
            renderProgress();
            sendFastCommandRetry(fastFlow.peerHost, { cmd: 'hotspot_ready', id: fastFlow.cmdId, ssid: o.ssid, pass: o.pass, host_ip: hostIp, from: state.device }, 12, function () {
                useHostHotspotNetwork();
            });
        }
    };
    window.onHotspotJoined = function (str) {
        var o; try { o = JSON.parse(str); } catch (e) { return; }
        if (!fastFlow) return;
        if (!o.ok) { fastFail(o.error || '无法连接热点'); return; }
        if (fastFlow.role === 'sender') {
            fastInfo = { active: true, pct: 0, text: '已连接对方热点，开始快速传输…', msg: '' };
            renderProgress();
            onFastLinkReady(o.gateway || fastFlow.hostIp || '192.168.43.1');
        } else {
            // Prefer the IPv4 assigned on the hotspot network (from LinkProperties
            // of the requested network); fall back to interface enumeration.
            var ip = o.ip || '';
            if (!ip) { try { if (window.LanApp && LanApp.getHotspotIp) ip = LanApp.getHotspotIp(); } catch (e) {} }
            var hostIpForLink = o.gateway || fastFlow.hostIp || '192.168.43.1';
            var pname = fastFlow.peerName || '对方';
            // Prefer a same-subnet peer (hotspot subnet may be 10.x, not 192.168.43.x)
            var prePeers = state.peers || [];
            for (var pi = 0; pi < prePeers.length; pi++) {
                var pp = prePeers[pi];
                if (pp.name === pname && pp.host && sameSlash24(pp.host, ip)) { hostIpForLink = pp.host; break; }
            }
            var joinedCmd = { cmd: 'joined', id: fastFlow.cmdId, peer_ip: ip };
            var sentTo = {};
            [hostIpForLink, o.gateway, fastFlow.hostIp].forEach(function (t) {
                if (t && !sentTo[t]) { sentTo[t] = 1; sendFastCommand(t, joinedCmd); }
            });
            fastPendingJoin = { cmdId: fastFlow.cmdId, peerName: pname, myIp: ip };
            fastFlow = null;
            fastLinkPeerIp = hostIpForLink;
            fastLinkPeerName = pname;
            setChannel('fast', hostIpForLink);
            fastInfo = { active: true, pct: 0, text: '热点已互联 ✓ 任意一方都可以发送文件', msg: '对方：' + pname + '（' + hostIpForLink + '）' };
            renderProgress();
        }
    };
    // 热点已经互联成功。发起方（sender，可能没有预先选文件）要么直接发送，
    // 要么停在传输页提示用户选择文件（双机同时进入快速传输页的流程）。
    function onFastLinkReady(peerIp) {
        var flow = fastFlow;
        if (!flow) return;
        setChannel('fast', peerIp);
        if (flow.file) { beginFastSend(peerIp); return; }
        fastFlow = null;
        fastLinkPeerIp = peerIp;
        fastLinkPeerName = (flow.peer && flow.peer.name) || peerIp;
        fastInfo = { active: true, pct: 0, text: '热点已互联 ✓ 请选择要发送的文件', msg: '将发送给 ' + fastLinkPeerName + '（' + peerIp + '）' };
        renderProgress();
        setTimeout(pickFastLinkedFile, 350);
    }
    function pickFastLinkedFile() {
        if (!fastLinkPeerIp) return;
        fastLinkSending = true;
        var input = $('fileInput'); input.value = ''; input.click();
    }
    async function beginFastSend(hostIp) {
        var flow = fastFlow;
        if (!flow || !flow.file) return;
        fastFlow = null; fastInfo = null;
        if (startNativeSend(hostIp, 47900, flow.file, (flow.peer && flow.peer.name) || hostIp, true)) return;
        try {
            await fetch('/api/send?host=' + encodeURIComponent(hostIp) + '&port=47900&name=' + encodeURIComponent(flow.file.name)
                + '&peer=' + encodeURIComponent((flow.peer && flow.peer.name) || hostIp), { method: 'POST', body: flow.file });
        } catch (e) { toast('快速传输失败：' + e); }
        try { if (window.LanApp && window.LanApp.stopHotspot) window.LanApp.stopHotspot(); } catch (e) { /* ignore */ }
        historyAt = 0; refresh();
    }
    // Fallback for the hotspot hand-off: when the other phone could not receive
    // the hotspot password via LAN (the host often leaves the router WiFi after
    // starting the hotspot), the user connects it manually in system WiFi
    // settings. Once that phone opens the App its UDP announce comes from the
    // hotspot subnet (a different IP); detect it and continue sending there.
    function maybeContinueFastByPeer() {
        if (!fastFlow || !state) return;
        var peers = state.peers || [];
        for (var i = 0; i < peers.length; i++) {
            var p = peers[i];
            if (!p.host) continue;
            if (fastFlow.role === 'sender' && fastFlow.peer && p.name === fastFlow.peer.name && p.host !== fastFlow.peer.host) {
                if (fastFlow.iAmHost) useHostHotspotNetwork();
                onFastLinkReady(p.host);
                return;
            }
            if (fastFlow.role === 'receiver' && fastFlow.iAmHost && fastFlow.peerHost
                    && p.host !== fastFlow.peerHost && (!fastFlow.peerName || p.name === fastFlow.peerName)) {
                var pname = fastFlow.peerName || p.name || '对方';
                useHostHotspotNetwork();
                fastFlow = null;
                fastLinkPeerIp = p.host; fastLinkPeerName = pname;
                setChannel('fast', p.host);
                fastInfo = { active: true, pct: 0, text: '热点已互联 ✓ 任意一方都可以发送文件', msg: '对方：' + pname + '（' + p.host + '）' };
                renderProgress();
                return;
            }
        }
    }
    function handleFastCommand(cmd) {
        if (!cmd || !cmd.cmd) return;
        var cid = String(cmd.id || '');
        if (cid && cid === lastFastCmdId) return;
        lastFastCmdId = cid;
        if (cmd.cmd === 'need_hotspot') {
            fastFlow = { role: 'receiver', iAmHost: true, cmdId: cid, peerHost: cmd.reply_host || '', peerName: cmd.from || '对方' };
            fastInfo = { active: true, pct: 0, text: '快速传输：对方请求本机开启热点…', msg: '本机更优，正在开启热点' };
            closeSubpages(); showTab('transfer'); renderProgress();
            try { if (window.LanApp && LanApp.startHotspot) LanApp.startHotspot(); } catch (e) { fastFail(e); }
        } else if (cmd.cmd === 'join_hotspot') {
            fastFlow = { role: 'receiver', iAmHost: false, cmdId: cid, hostIp: cmd.host_ip || '192.168.43.1', peerName: cmd.from || '对方' };
            fastInfo = { active: true, pct: 0, text: '快速传输：正在连接对方热点…', msg: '请在系统弹窗点「连接」' };
            closeSubpages(); showTab('transfer'); renderProgress();
            try { if (window.LanApp && LanApp.joinHotspot) LanApp.joinHotspot(cmd.ssid, cmd.pass); } catch (e) { fastFail(e); }
        } else if (cmd.cmd === 'hotspot_ready') {
            if (!fastFlow || fastFlow.role !== 'sender') fastFlow = { role: 'sender', cmdId: cid, iAmHost: false, peer: null, file: null };
            fastFlow.cmdId = cid;
            fastFlow.hostIp = cmd.host_ip || '192.168.43.1';
            fastFlow.peerName = cmd.from || fastFlow.peerName || '对方';
            fastInfo = { active: true, pct: 0, text: '快速传输：正在连接对方热点…', msg: '请在系统弹窗点「连接」' };
            closeSubpages(); showTab('transfer'); renderProgress();
            try { if (window.LanApp && LanApp.joinHotspot) LanApp.joinHotspot(cmd.ssid, cmd.pass); } catch (e) { fastFail(e); }
        } else if (cmd.cmd === 'joined') {
            if (fastFlow && fastFlow.role === 'sender' && fastFlow.iAmHost && cmd.peer_ip) {
                useHostHotspotNetwork();
                onFastLinkReady(cmd.peer_ip);
            }
            else if (fastFlow && fastFlow.role === 'receiver' && fastFlow.iAmHost && cmd.peer_ip) {
                var pname2 = fastFlow.peerName || '对方';
                useHostHotspotNetwork();
                fastFlow = null;
                fastLinkPeerIp = cmd.peer_ip; fastLinkPeerName = pname2;
                fastInfo = { active: true, pct: 0, text: '热点已互联 ✓ 任意一方都可以发送文件', msg: '对方：' + pname2 + '（' + cmd.peer_ip + '）' };
                renderProgress();
            }
        } else if (cmd.cmd === 'lan_ready') {
            if (fastFlow) {
                fallbackFastToCurrentLan('', false);
            } else if (!fastLinkPeerIp && state) {
                var lpeers = state.peers || [];
                for (var li = 0; li < lpeers.length; li++) {
                    var lp = lpeers[li];
                    if (lp.host && (!cmd.from || lp.name === cmd.from)) {
                        fastLinkPeerIp = lp.host;
                        fastLinkPeerName = lp.name || cmd.from || lp.host;
                        fastInfo = { active: true, pct: 0, text: '已通过当前 WiFi 直连 ✓ 任意一方都可以发送文件',
                            msg: '对方：' + fastLinkPeerName + '（' + fastLinkPeerIp + '）' };
                        renderProgress();
                        break;
                    }
                }
            }
        }
        if (cmd.cmd === 'need_hotspot' || cmd.cmd === 'join_hotspot' || cmd.cmd === 'hotspot_ready' || cmd.cmd === 'joined' || cmd.cmd === 'lan_ready') {
            setChannel('fast', fastChannelPeerHint());
        }
    }

    function fastMyScore() {
        var s = state ? Number(state.score || 0) : 0;
        try { if (window.LanApp && LanApp.getDeviceScore) s = Math.max(s, Number(LanApp.getDeviceScore()) || 0); } catch (e) {}
        return s;
    }
    function startFastInterconnect(peer) {
        if (!(window.LanApp && window.LanApp.startHotspot && window.LanApp.joinHotspot)) {
            toast('快速传输仅限 App 使用，网页端请用普通发送');
            return;
        }
        if (fastFlow || fastLinkPeerIp) return;
        var myScore = fastMyScore();
        var peerScore = Number(peer.score || 0);
        var iAmHost = myScore > peerScore || (myScore === peerScore && String((state && state.device) || '') <= String(peer.name || ''));
        var cmdId = 'fast-' + Date.now() + '-' + Math.floor(Math.random() * 10000);
        fastFlow = { role: 'sender', iAmHost: iAmHost, cmdId: cmdId, file: null, peer: peer };
        fastInfo = { active: true, pct: 0, text: '快速传输：正在协商热点互联…', msg: iAmHost ? '本机更优，正在开启热点' : '对方更优，将请求对方开启热点' };
        setChannel('fast', (peer && peer.host) || '');
        closeSubpages(); showTab('transfer'); renderProgress();
        if (iAmHost) {
            try { window.LanApp.startHotspot(); } catch (e) { fastFail(e); }
        } else {
            sendFastCommandRetry(peer.host, { cmd: 'need_hotspot', id: cmdId, reply_host: fastLanHost(), from: state.device }, 5);
        }
    }
    function renderFastPeers() {
        var box = $('fastPeers'); if (!box) return;
        var peers = state ? (state.peers || []) : [];
        $('fastPeerCount').textContent = peers.length;
        if (!peers.length) {
            box.innerHTML = '<div class="muted">未发现设备：请让另一台手机安装 App 并连接同一 WiFi / 热点，然后点「刷新」。</div>';
            return;
        }
        box.innerHTML = '';
        var ready = [];
        peers.forEach(function (p) {
            if (p.fast) ready.push(p);
            var row = document.createElement('div');
            row.className = 'row-item';
            var avatar = document.createElement('div');
            avatar.className = 'avatar';
            avatar.textContent = (p.name || '?').slice(0, 1).toUpperCase();
            var left = document.createElement('div');
            left.className = 'row-main';
            var nm = document.createElement('div');
            nm.className = 'name'; nm.textContent = p.name || 'lan-projects 设备';
            var sub = document.createElement('div');
            sub.className = 'muted small';
            sub.textContent = p.host + ':' + p.port + (p.score ? (' · 性能分 ' + p.score) : '') + (p.fast ? ' · 已进入快速传输页' : ' · 尚未进入快速传输页');
            left.appendChild(nm); left.appendChild(sub);
            var btn = document.createElement('button');
            if (p.fast) {
                btn.className = 'btn primary small'; btn.textContent = '热点互联';
                btn.onclick = function () { fastAutoStarted = true; startFastInterconnect(p); };
            } else {
                btn.className = 'btn ghost small'; btn.textContent = '等待对方'; btn.disabled = true;
            }
            row.appendChild(avatar); row.appendChild(left); row.appendChild(btn);
            box.appendChild(row);
        });
        // 两台手机都进入快速传输页 → 评分更高的那一台自动发起热点互联
        if (!fastFlow && !fastLinkPeerIp && !fastAutoStarted && ready.length) {
            for (var i = 0; i < ready.length; i++) {
                var p = ready[i], my = fastMyScore(), ps = Number(p.score || 0);
                var shouldStart = my > ps || (my === ps && String((state && state.device) || '') <= String(p.name || ''));
                if (shouldStart) { fastAutoStarted = true; startFastInterconnect(p); break; }
            }
        }
    }
    $('fastEntryBtn').onclick = function () {
        fastAutoStarted = false;
        if (!fastLinkPeerIp) fastLinkPeerName = '';
        if (!fastFlow) fastInfo = null;
        setChannel('fast', fastChannelPeerHint());
        $('subpageFast').hidden = false; setFastReady(true); renderFastPeers(); window.scrollTo(0, 0);
    };
    $('nearbyEntryBtn').onclick = function () {
        if (isFastBusy()) { toast('快速传输进行中，请先结束快速传输'); return; }
        setChannel('nearby');
        $('subpageNearby').hidden = false;
        renderPeers();
        window.scrollTo(0, 0);
    };
    $('guestsEntryBtn').onclick = function () {
        if (isFastBusy()) { toast('快速传输进行中，请先结束快速传输'); return; }
        setChannel('guest');
        $('subpageGuests').hidden = false;
        renderGuestsAndUrls();
        window.scrollTo(0, 0);
    };
    $('fastBack').onclick = function () {
        $('subpageFast').hidden = true; setFastReady(false); fastAutoStarted = false;
        if (!fastLinkPeerIp) { try { if (window.LanApp && LanApp.stopHotspot) LanApp.stopHotspot(); } catch (e) { /* ignore */ } }
        if (isFastBusy() || fastFlow || fastLinkPeerIp) setChannel('fast', fastChannelPeerHint());
        else setChannel('idle');
    };
    $('nearbyBack').onclick = function () {
        $('subpageNearby').hidden = true;
        setChannel('idle');
    };
    $('guestsBack').onclick = function () {
        $('subpageGuests').hidden = true;
        setChannel('idle');
    };
    $('fastLinkSendBtn').onclick = function () {
        if (!fastLinkPeerIp) return;
        fastInfo = null; renderProgress();
        pickFastLinkedFile();
    };
    $('fastEndBtn').onclick = function () {
        fastInfo = null; fastFlow = null;
        fastLinkPeerIp = ''; fastLinkPeerName = ''; fastAutoStarted = false;
        setChannel('idle');
        try { if (window.LanApp && LanApp.stopHotspot) LanApp.stopHotspot(); } catch (e) { /* ignore */ }
        renderProgress();
        toast('已断开热点互联');
    };
    $('fastScanBtn').onclick = function () {
        api('/api/scan', { method: 'POST' }).catch(function () {});
        setTimeout(refresh, 500); setTimeout(refresh, 1200);
    };

    // ---------------------------------------------------------------- glass theme
    var GLASS_LABELS = {
        off: '关闭 · 纯色界面',
        soft: '清透 · 轻薄透亮',
        standard: '标准 · 半透明磨砂',
        strong: '浓郁 · 深度模糊'
    };
    function applyGlassLevel(level, persist) {
        if (!GLASS_LABELS.hasOwnProperty(level)) level = 'standard';
        document.documentElement.setAttribute('data-glass', level);
        var sub = $('glassSub');
        if (sub) sub.textContent = GLASS_LABELS[level];
        var btns = document.querySelectorAll('.glass-level-btn');
        for (var i = 0; i < btns.length; i++) {
            var on = btns[i].getAttribute('data-level') === level;
            btns[i].classList.toggle('active', on);
            btns[i].setAttribute('aria-pressed', on ? 'true' : 'false');
        }
        if (persist) {
            try { localStorage.setItem('lanp_glass', level); } catch (e) { /* ignore */ }
        }
    }
    function initGlassSetting() {
        var saved = 'standard';
        try { saved = localStorage.getItem('lanp_glass') || 'standard'; } catch (e) { /* ignore */ }
        applyGlassLevel(saved, false);
        var btns = document.querySelectorAll('.glass-level-btn');
        for (var i = 0; i < btns.length; i++) {
            btns[i].onclick = function () {
                var level = this.getAttribute('data-level');
                applyGlassLevel(level, true);
                toast('玻璃质感：' + (GLASS_LABELS[level] || '标准').split(' · ')[0]);
            };
        }
    }

    // ---------------------------------------------------------------- boot
    // Called from MainActivity.onBackPressed(): a hardware back press first
    // closes the current subpage / sheet, then returns to the 设备 tab, and only
    // exits the app when there is nothing left to go back to.
    window.lanBack = function () {
        if ($('subpageNearby') && !$('subpageNearby').hidden) { $('nearbyBack').click(); return true; }
        if ($('subpageGuests') && !$('subpageGuests').hidden) { $('guestsBack').click(); return true; }
        if ($('subpageFast') && !$('subpageFast').hidden) { $('fastBack').click(); return true; }
        if ($('updateOverlay') && !$('updateOverlay').hidden) { closeUpdateDialog(); return true; }
        if ($('subpageUpdate') && !$('subpageUpdate').hidden) { $('subpageUpdate').hidden = true; return true; }
        if ($('subpageAbout') && !$('subpageAbout').hidden) { $('subpageAbout').hidden = true; return true; }
        if ($('saveSheetOverlay') && !$('saveSheetOverlay').hidden) { $('saveSheetOverlay').hidden = true; return true; }
        if ($('previewOverlay') && !$('previewOverlay').hidden) { $('previewBody').innerHTML = ''; $('previewActions').innerHTML = ''; $('previewOverlay').hidden = true; return true; }
        if ($('offerOverlay') && !$('offerOverlay').hidden) {
            if (state && state.offers && state.offers[0]) respond(state.offers[0].id, false);
            return true;
        }
        var dev = $('tab-devices');
        if (dev && dev.hidden) { showTab('devices'); return true; }
        return false;
    };

    var tabBtns = document.querySelectorAll('.tab-btn');
    for (var t = 0; t < tabBtns.length; t++) {
        (function (btn) {
            btn.onclick = function () { showTab(btn.getAttribute('data-tab')); };
        })(tabBtns[t]);
    }
    var savedTab = 'devices';
    try { savedTab = localStorage.getItem('lanp_tab') || 'devices'; } catch (e) { /* ignore */ }
    try { var hashTab = location.hash.replace('#', ''); if (TABS.indexOf(hashTab) >= 0) savedTab = hashTab; } catch (e) { /* ignore */ }
    showTab(savedTab);
    setChannel('idle');
    initSettings();
    initGlassSetting();
    loadHistory();
    refresh();
    setInterval(refresh, 600);
    setTimeout(function () { try { api('/api/scan', { method: 'POST' }); } catch (e) { /* ignore */ } }, 120);
})();
