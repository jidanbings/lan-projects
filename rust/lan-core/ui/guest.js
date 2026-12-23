// 网页访客端（由主机 Rust daemon 提供给同一局域网内没有安装 App 的浏览器）。
// 只与主机 daemon 的 /api/guest/* 交互：offer/status/upload + 主机分享的 inbox/accept/download。
(function () {
    'use strict';
    var $ = function (id) { return document.getElementById(id); };
    // Stable per-browser id (localStorage): reloading/refreshing this page must
    // NOT register a new guest each time (that used to pile up many duplicate
    // "网页访客" cards on the host page).
    function getGuestId() {
        try {
            var id = window.localStorage.getItem('lanp_guest_id');
            if (!id || !/^[0-9a-f]{16,64}$/.test(id)) {
                id = randomHex(16);
                window.localStorage.setItem('lanp_guest_id', id);
            }
            return id;
        } catch (e) {
            return randomHex(16);
        }
    }
    var guestId = getGuestId();
    var guestName = '网页访客-' + guestId.slice(0, 4);
    var selectedFile = null;
    var sending = null;           // {id, token}
    var currentShare = null;
    var doneKind = '';
    var toastTimer = null;

    function randomHex(n) {
        var out = '';
        if (window.crypto && window.crypto.getRandomValues) {
            var b = new Uint8Array(n);
            window.crypto.getRandomValues(b);
            for (var i = 0; i < n; i++) out += ('0' + b[i].toString(16)).slice(-2);
        } else {
            for (var j = 0; j < n; j++) out += Math.floor(Math.random() * 16).toString(16);
        }
        return out;
    }
    function fmtSize(b) {
        b = Number(b) || 0;
        if (b < 1024) return b + ' B';
        var kb = b / 1024;
        if (kb < 1024) return kb.toFixed(1) + ' KB';
        var mb = kb / 1024;
        if (mb < 1024) return mb.toFixed(1) + ' MB';
        return (mb / 1024).toFixed(2) + ' GB';
    }
    function toast(msg) {
        var t = $('toast');
        t.textContent = msg; t.hidden = false;
        clearTimeout(toastTimer);
        toastTimer = setTimeout(function () { t.hidden = true; }, 2800);
    }
    function postJson(path, obj) {
        return fetch(path, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(obj) }).then(function (r) { return r.json(); });
    }
    function sasDisplay(code) {
        code = String(code || '');
        return code.length === 6 ? code.slice(0, 3) + ' ' + code.slice(3) : code;
    }

    // ---- host info ----
    fetch('/api/guest/info', { cache: 'no-store' }).then(function (r) { return r.json(); }).then(function (info) {
        $('hostLine').textContent = '正在访问主机「' + (info.host || 'lan-projects') + '」 · 同一局域网直连';
    }).catch(function () { $('hostLine').textContent = '无法连接主机'; });

    // ---- presence heartbeat (so the host page can list us and send us files) ----
    function presence() {
        fetch('/api/guest/presence', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ id: guestId, name: guestName }) }).catch(function () {});
    }
    presence();
    setInterval(presence, 2000);

    // ---- guest -> host ----
    $('pickBtn').onclick = function () { $('file').value = ''; $('file').click(); };
    $('file').onchange = function () {
        var f = this.files && this.files[0];
        if (!f) return;
        selectedFile = f;
        $('pickName').textContent = f.name;
        $('pickSize').textContent = fmtSize(f.size);
        startOffer(f);
    };

    function startOffer(file) {
        $('sendBox').hidden = false;
        $('sendCode').textContent = '';
        $('sendHint').textContent = '';
        $('sendBar').style.width = '0%';
        $('sendStatus').textContent = '正在生成验证码…';
        sending = null;
        postJson('/api/guest/offer', { name: file.name, size: file.size, from: guestName }).then(function (o) {
            if (!o || !o.id) { $('sendStatus').textContent = '主机拒绝了请求：' + ((o && o.error) || '未知错误'); return; }
            sending = { id: o.id, token: o.token, name: file.name, size: file.size, accepted: false };
            $('sendCode').textContent = sasDisplay(o.code);
            $('sendStatus').textContent = '等待主机确认接收…';
            $('sendHint').textContent = '请让主机使用者核对屏幕上的 6 位验证码是否一致';
            pollStatus();
        }).catch(function (e) { $('sendStatus').textContent = '请求失败：' + e; });
    }

    function pollStatus() {
        if (!sending || sending.accepted) return;
        var s = sending;
        fetch('/api/guest/status?id=' + s.id + '&token=' + s.token, { cache: 'no-store' })
            .then(function (r) { return r.json(); })
            .then(function (st) {
                if (!sending || sending.id !== s.id) return;
                if (st.state === 'rejected') {
                    $('sendStatus').textContent = '主机拒绝了这次发送';
                    $('sendHint').textContent = '';
                    sending = null;
                    return;
                }
                if (st.state === 'cancelled') {
                    $('sendStatus').textContent = '主机已取消接收';
                    $('sendHint').textContent = '';
                    $('sendCode').textContent = '';
                    sending = null;
                    return;
                }
                if (st.state === 'accepted' || st.state === 'receiving' || st.state === 'done') {
                    if (!s.accepted) {
                        s.accepted = true;
                        uploadFile(s);
                    }
                    return;
                }
                setTimeout(pollStatus, 500);
            })
            .catch(function () { setTimeout(pollStatus, 800); });
    }

    function uploadFile(s) {
        var file = selectedFile;
        if (!file) { $('sendStatus').textContent = '文件已失效，请重新选择'; return; }
        $('sendStatus').textContent = '正在上传到主机…';
        $('sendHint').textContent = '';
        var xhr = new XMLHttpRequest();
        xhr.open('POST', '/api/guest/upload?id=' + s.id + '&token=' + s.token);
        xhr.setRequestHeader('Content-Type', 'application/octet-stream');
        xhr.upload.onprogress = function (ev) {
            if (ev.lengthComputable) {
                var pct = Math.round(ev.loaded * 100 / ev.total);
                $('sendBar').style.width = pct + '%';
                $('sendStatus').textContent = '正在上传 ' + pct + '% · ' + fmtSize(ev.loaded) + ' / ' + fmtSize(ev.total);
            }
        };
        xhr.onload = function () {
            var ok = false;
            try { ok = JSON.parse(xhr.responseText).ok === true; } catch (e) {}
            if (ok) {
                $('sendBar').style.width = '100%';
                $('sendStatus').textContent = '✓ 已发送给主机：' + s.name;
                $('sendCode').textContent = '';
                $('sendHint').textContent = '';
                showDone('sent', s.name, '已发送给主机');
            } else {
                $('sendStatus').textContent = '上传失败：' + xhr.responseText;
            }
            sending = null;
        };
        xhr.onerror = function () { $('sendStatus').textContent = '上传失败（网络错误）'; sending = null; };
        xhr.send(file);
    }

    // ---- host -> guest ----
    function pollInbox() {
        fetch('/api/guest/inbox?guestId=' + guestId, { cache: 'no-store' })
            .then(function (r) { return r.json(); })
            .then(function (res) {
                var offers = (res && res.offers) || [];
                if (!offers.length) {
                    if (!$('offerOverlay').hidden && currentShare) { $('offerOverlay').hidden = true; currentShare = null; }
                    return;
                }
                var o = offers[0];
                if (currentShare && currentShare.id === o.id && !$('offerOverlay').hidden) return;
                currentShare = o;
                $('offerFrom').textContent = '来自「' + (o.host || '主机') + '」';
                $('offerName').textContent = o.name || 'file';
                $('offerSize').textContent = fmtSize(o.size);
                $('offerCode').textContent = sasDisplay(o.code);
                $('offerOverlay').hidden = false;
            }).catch(function () {});
    }
    setInterval(pollInbox, 700);
    pollInbox();

    $('offerReject').onclick = function () {
        if (!currentShare) return;
        postJson('/api/guest/reject-share', { id: currentShare.id, guestId: guestId }).catch(function () {});
        $('offerOverlay').hidden = true;
        currentShare = null;
    };
    $('offerAccept').onclick = function () {
        if (!currentShare) return;
        var s = currentShare;
        postJson('/api/guest/accept-share', { id: s.id, guestId: guestId }).then(function (r) {
            if (!r || !r.ok) { toast('无法接收：' + ((r && r.error) || '未知错误')); return; }
            $('offerOverlay').hidden = true;
            currentShare = null;
            // Trigger a normal browser download from the host daemon.
            var a = document.createElement('a');
            a.href = '/api/guest/download?id=' + s.id + '&guestId=' + guestId;
            a.download = s.name || 'file';
            document.body.appendChild(a);
            a.click();
            setTimeout(function () { if (a.parentNode) a.parentNode.removeChild(a); }, 2000);
            $('inboxHint').textContent = '已开始下载：' + (s.name || '文件');
            setTimeout(function () { showDone('received', s.name || '文件', '已开始下载到浏览器'); }, 500);
        }).catch(function (e) { toast('请求失败：' + e); });
    };

    function showDone(kind, name, msg) {
        doneKind = kind;
        $('doneTitle').textContent = kind === 'sent' ? '发送完成' : '接收完成';
        $('doneName').textContent = name || '文件';
        $('doneMsg').textContent = msg || '';
        $('doneAgain').textContent = kind === 'sent' ? '继续发送' : '继续接收';
        $('doneOverlay').hidden = false;
    }
    function resetSendPick() {
        selectedFile = null; sending = null;
        $('sendBox').hidden = true;
        $('pickName').textContent = '未选择文件';
        $('pickSize').textContent = '点右侧按钮选择要发送的文件';
        $('sendStatus').textContent = '';
        $('sendCode').textContent = '';
        $('sendHint').textContent = '';
        $('sendBar').style.width = '0%';
    }
    $('doneAgain').onclick = function () {
        $('doneOverlay').hidden = true;
        if (doneKind === 'sent') {
            resetSendPick();
            $('pickBtn').click();
        } else {
            $('inboxHint').textContent = '等待主机发来下一个文件…';
        }
    };
    $('doneEnd').onclick = function () {
        $('doneOverlay').hidden = true;
        if (doneKind === 'sent') resetSendPick();
        else $('inboxHint').textContent = '本次接收已结束';
    };
})();
