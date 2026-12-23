# lan-projects 架构说明

> 一句话：**一个 Rust daemon 跑遍手机、电脑、网页三端** —— 本机内嵌网页 ↔ 本机 Rust HTTP/API ↔ Rust 加密直连引擎 ↔ 对端 Rust daemon。

## 1. 组成

| 层 | 位置 | 说明 |
|---|---|---|
| Rust 引擎 | `rust/lan-core/src/engine.rs` | UDP 发现（按设备 instance id 去重，多地址只显示一条）、TCP 监听、握手确认、4MB 分块加密收发、文件读写、进度/事件 |
| 加密 | `src/crypto.rs`, `src/wire.rs` | X25519(临时) → HKDF-SHA256 → 方向独立 AES-256-GCM；6 位 SAS；计数器 nonce + 序号 |
| Rust daemon | `src/daemon.rs` + `ui/` | 本地 HTTP 服务器（`127.0.0.1:37100`）：内嵌网页 + `/api/state` `/api/scan` `/api/respond` `/api/send`；事件/发现线程 |
| 桌面端 | `src/bin/lanp.rs` | `lanp.exe`：直接 `Daemon::start(...)`，打印地址并可 `--open` 打开浏览器 |
| Android 壳 | `app/app/src/main/java/io/lanprojects/phone/` | `MainActivity`：JNI 启动 daemon → WebView 载入 `http://127.0.0.1:37100/`；文件选择后将文件描述符直接交给 Rust 内核发送（失败时回退 HTTP 上传）。`RustEngine`：启动/停止 daemon 与原生 fd 发送 |
| 打包 | `app/app/build.gradle` | 仅 `liblan_core.so` + 1 dex（~14KB）+ 矢量图标 + 资源（9 个 zip 条目）；零第三方依赖；压缩 .so |

**核心链路只有本机页面、Rust HTTP/API 与加密直连引擎，没有额外运行时层。**

## 2. 数据流

```
[手机 App 内 WebView] 或 [电脑浏览器]   ——同一张内嵌网页——
        │  HTTP 127.0.0.1:37100（仅本机）
        ▼
  本机 Rust daemon（daemon.rs）
        │  HTTP 请求体文件 → Engine::send_reader（边读边加密，不整份缓存）
        ▼
  Rust 引擎（engine.rs）── UDP 45682 发现 ── 局域网内其他 daemon
        │  TCP 47900 直连 + LPF1 加密帧（不经任何中继）
        ▼
  对端 Rust 引擎 → 写接收目录 → 事件 → 对端网页 /api/state → 弹窗/已收到
```

## 3. LPF1 传输协议

1. **发现**：UDP 45682 `{"t":"lp-probe","v":1,"app":"lan-fast","nonce":"…"}` 广播到 255.255.255.255 与每张网卡的定向广播；其他引擎回 `lp-announce{name,port,id}`。每 1.5s 自动探测，20s 内无应答的对端会被移出列表。
2. **握手**：TCP 47900；客户端→服务端 `"LPF1" | 0x01 | X25519 公钥(32)`，服务端回同样格式的临时公钥；每连接都新生成。
3. **密钥**：`HKDF-SHA256(salt="lan-fast-v1", ikm=共享密钥)` → `c2s` 32B、`s2c` 32B；`sas` 从独立 HKDF 块取 8 字节 mod 1,000,000 → 6 位数字（两边显示，人工核对）。
4. **帧**：`len(u32 BE) | nonce(12) | ciphertext | tag(16)`；nonce 为每方向单调计数器（接收端校验必须等于下一个值，认证成功才推进）；数据帧明文 = `seq(u64 BE) | bytes`。
5. **控制**（AES-GCM 加密 JSON）：`offer{name,size,from}` → 接收方页面确认后 `accept` / `reject` → 数据帧（≤4MB/块，序号 0..）→ 接收方按声明大小收齐后回 `done{ok}`。
6. **保存**：接收方写 `save_dir/recv-<pid>-<id>.part`（文件名清洗），成功后事件 `received{ok,name,path,size}`；失败/拒绝立即删除。
7. **发送源**：桌面端读文件；Android 壳用 `ACTION_GET_CONTENT` 返回的 URI，网页 `fetch(..., {body: File})` 把文件作为原始 HTTP body 交给本机 daemon；`Engine::send_reader` 以 HTTP 请求体（`Take<TcpStream>`）为 `Read` 源边读边加密。

## 4. 本地 HTTP API（只绑定 127.0.0.1:37100）

| 方法/路径 | 说明 |
|---|---|
| `GET /` `/app.js` `/style.css` | 内嵌 UI（`include_str!`；无外网资源） |
| `GET /api/state` | `{device, tcpPort, uiPort, peers, offers, progress, received, channel}`；页面每 600ms 轮询 |
| `POST /api/scan` | 立即发一次 UDP 发现探针 |
| `POST /api/channel` | `{channel: fast|nearby|guest|idle, peerIp}` → 切换当前传输通道；切换时立即拒绝其他通道的待处理请求 |
| `POST /api/respond` | `{id, accept}` → 处理接收弹窗；只允许接受当前通道的请求 |
| `POST /api/send?host&port&name` | 请求体 = 文件字节（`Content-Length`）。`send_reader` 先发 offer、等对端接收后才从 body 读取 → 对端拒绝时直接回错误 JSON；无全量缓冲 |
| `/api/guest/*`（仅局域网访客页可访问） | 网页访客：`offer/status/upload`（访客→主机，主机 `/api/respond` 核对验证码后接受）；`presence/inbox/accept-share/reject-share/download` + 本地 `share`（主机→访客）。非回环请求只能访问访客页面与这些端点，其它本地 API 一律 403；只有当前通道为 `guest` 时才接受 `offer` / `share` |

**通道隔离**：设备首页的「快速传输 / 附近的设备 / 网页访客」各自通过 `/api/channel` 激活一个通道。`nearby` 只接受 App 原生直传 offer，`guest` 只接受网页访客 offer / share，`fast` 只接受当前热点对端 IP 的原生 offer。Rust 事件线程在 offer 到达时立即拒绝不匹配的通道，不会弹出接收框或留下可被错误接受的请求。

Android 侧 `network_security_config.xml` 只允许 `127.0.0.1`/`localhost` 明文 HTTP；应用只声明 `INTERNET` 权限。

## 5. 安全

| 威胁 | 防护 |
|---|---|
| 局域网被动嗅探 | X25519 临时密钥 + AES-256-GCM；每连接一会话密钥，前向保密 |
| 中间人 | 两端显示同一 6 位 SAS（由 ECDH 共享密钥派生）；接收方核对并点击接收；MITM 两端 SAS 不同 |
| 恶意中继重排/重放/丢块 | 计数器 nonce + 明文序号，GCM 认证失败即断 |
| 路径穿越 / 非法文件名 | `sanitize_filename`：取 basename、去非法字符、限制长度；只写入引擎自己的 save_dir |
| 本机其他网页/应用访问 API | HTTP 仅监听 `127.0.0.1`；仅本机；无跨域凭据 |
| 本地明文窃听 | 本机页面/API 只走回环；局域网快速传输信令走热点内明文 HTTP，文件数据仍走加密 TCP |
| 权限滥用 | 仅申请局域网通信、附近 WiFi/热点、保存文件与安装更新所需权限；无相机/通讯录/通知/后台服务 |

## 6. 体积与依赖

当前版本只包含 Rust `.so`（压缩后 ~0.3MB）、矢量图标、dex、清单与资源，共 **约 0.5MB**，不依赖第三方 Android 库或额外前端运行时。
