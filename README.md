# lan-projects · Rust 内核

局域网文件互传工具：**手机 App、电脑程序、浏览器页面是同一套 Rust 内核 + 同一张网页**。
同一 WiFi / 热点下自动发现彼此，文件经端到端加密的直连 TCP 传输，不经过服务器、不需要联网。

> 提示：请及时更新 App 到最新版本，以获取更快的传输速度和最新修复。

---

## 为什么 APK 只有 ~0.4MB

项目只有一个轻量的 Rust 内核和一套内嵌单页界面：

| 组成 | 实现 |
|---|---|
| 核心 / 传输 | Rust 内核：设备发现、加密直连、文件收发与本地 HTTP 服务 |
| 界面 | 一套精简的内嵌 HTML / JS / CSS，由本机 Rust 二进制直接提供 |
| Android 壳 | 1 个 Activity + 1 个 JNI 桥（dex 约 14KB），仅使用系统 WebView |
| 第三方依赖 | **零 Android 第三方依赖**（仅系统 WebView + Rust `.so`） |
| 安装包 | **约 0.5MB**（Rust 引擎 `.so` + 矢量图标 + dex + 清单/资源，无位图） |

---

## 三端怎么用

| 端 | 启动方式 | 页面 |
|---|---|---|
| 📱 Android (9.0+，arm64) | 从 [Releases](https://github.com/jidanbings/lan-projects/releases/latest) 下载并安装最新版 APK，点开即用（应用直接就是共享页面） | App 内 WebView 打开本机 Rust daemon 的 `http://127.0.0.1:37100/` |
| 💻 Windows 10/11 x64 | 解压电脑包，双击 `start-rust.bat`（或 `lanp.exe --open`） | 浏览器自动打开 `http://127.0.0.1:37100/` |
| 🌐 网页 | 就是上面两个“页面”——同一个 HTML/JS/CSS，由每台设备本机的 Rust daemon 提供 | `http://127.0.0.1:37100/` |

**发送文件**

1. 两台设备连同一个 WiFi / 热点，各自打开页面（手机打开 App；电脑双击 `start-rust.bat`，首次运行 Windows 防火墙请允许「专用网络」）。
2. 在设备首页点击 **「附近的设备」** 进入对应页面，它会自动列出对方（每 1.5 秒广播一次发现探针，无需手动操作）。
3. 在任意一端，点对方设备旁的 **「发送文件」**，选择文件。
4. 对方页面弹出接收窗口，显示 **6 位验证码**；核对两台设备屏幕上的数字一致后点「接收」。
5. 进度条实时更新；完成后文件到对方「已收到」：
   - 电脑：`lanp.exe` 同目录的 `lan-projects-received/`
   - 手机：`Android/data/io.lanprojects.phone/files/Download/Shared/`

> 发送方页面上也会显示同一个 6 位验证码，供对方核对。验证码不一致（可能有人在中间转发）请点「拒绝」。

**页面右上角**
- 页面采用移动 App 风格：底部固定标签栏 **📡 设备 / ⚡ 传输 / 🕘 历史 / ⚙ 设置**（电脑浏览器同样是居中 App 面板）。
- 界面：柔光渐变背景 + 液态玻璃半透明卡片 + 靛蓝 / 青色点缀；底部悬浮玻璃导航栏，线性 SVG 图标；顶部设备栏仅在设备页显示。设置 → 外观可切换「玻璃质感」：关闭 / 清透 / 标准 / 浓郁。「历史」里是「传输记录」——发送 / 接收分栏、按时间分组、文件类型图标、行右侧文件夹按钮。
- **设备首页三通道**：**快速传输 / 附近的设备 / 网页访客** 分别进入三个独立页面。同一时间只允许当前页面的通道收发文件，其他通道的请求由 Rust 内核自动拒绝；快速传输进行中也会自动拒绝附近设备和网页访客的请求，避免数据串流。
- **🕘 历史**：查看最近传输记录（发送 / 接收、对方、大小、时间、成功失败），持久化在接收目录 `history.json`，可清空。
- **⚙ 设置**：文件保存位置、软件更新（读取 GitHub 最新 Release 的更新说明，并可下载安装最新 APK）、关于（GitHub 图标进入项目主页）。
- 网页访客使用浏览器 `localStorage` 中的稳定访客 id，刷新页面不会在主机列表里多出重复访客；附近设备按实例 id + 地址去重。
- **App 内打开 / 预览**：在「传输 → 最近传输」或「历史」里，点击带本机文件副本的记录：照片显示预览图（列表带缩略图）、视频/音频可直接播放、文本文件内联查看；其他类型可「用其他应用打开」（Android 经 `OpenProvider` 临时授权）或下载原文件。`GET /api/file?id=<历史 id>` 仅对本机 history 引用且位于保存目录内的文件提供服务。Android 端已发送记录只保存原始文件的持久化 SAF URI 引用，不复制到 App 私有目录；点击记录会尝试直接打开原文件（原文件被移动或删除后无法打开）。
- **传输加速**：Android arm64 启用 ARMv8 硬件 AES / GHASH 指令（运行时检测，不支持时自动回退软件实现）；系统文件选择后，Rust 内核直接从文件描述符读取并加密发送，不再经 WebView 复制上传一遍。

### 🌐 别人只用浏览器（网页访客，不用装 App）

1. 在设备首页点击 **「网页访客」** 进入对应页面，上面会列出本机局域网地址（如 `http://192.168.1.23:37100/`）。
2. 让对方在同一 WiFi / 热点下，用手机或电脑的浏览器直接打开这个地址——看到的是「网页访客」页面，**无需安装任何东西**。主机需停留在「网页访客」页面，网页访客的发送请求才会被接收。
3. **网页访客 → 主机**：访客点「选择文件」，页面显示 6 位验证码；你的主机页面会弹出接收窗口显示同一个验证码，你核对一致后点「接收」，对方浏览器开始上传，文件进入你的「下载」目录。
4. **主机 → 网页访客**：你的页面「网页访客」列表里会出现对方（如 `网页访客-a1b2`），点「发送文件」选文件；你页面显示 6 位验证码，对方浏览器弹出接收窗口核对后点「接收并下载」，文件进入对方浏览器的下载目录。

> 访客通道是浏览器 ↔ 主机的同一局域网内直连（HTTP），适合临时/可信网络；两台都安装 App/电脑端时始终使用端到端加密的 LPF1 直传。本机页面须保持打开，网页访客才能看到主机发来的文件。

**电脑端命令行参数**

```
lanp.exe [--name 设备名] [--ui-port 37100] [--tcp-port 47900] [--save-dir 目录] [--open]
```

---

## 安全模型

- **每个文件一条独立连接**：临时 X25519 ECDH（前向保密）→ HKDF-SHA256 → 两个方向各自独立的 **AES-256-GCM** 密钥；无长期密钥保存。
- **序号防重排 / 重放 / 丢块**：4MB 帧（兼顾老手机，更省 CPU/IO）带隐式计数器 nonce，明文前 8 字节分块序号一起被 GCM 认证；乱序或重放立即中止。
- **人工身份核对**：握手后两端显示相同的 6 位 SAS（由共享密钥派生）；接收方必须核对一致并点击「接收」才会开始接收。中间人会得到不同的验证码。
- **文件名清洗**：去掉路径分隔符/控制字符，接收方只能写进自己的保存目录。
- **最小攻击面**：本地页面/API 只监听 `127.0.0.1:37100`；Android 权限仅用于局域网通信、发现附近 WiFi/热点、保存文件和安装更新；明文 HTTP 只用于局域网直连（含热点快速传输信令），文件和信令都不经过公网服务器。
- **无云端、无账号、无遥测、无 Node、无外网资源**：页面完全由本机 Rust 二进制内嵌提供。

---

## 项目结构

```
lan-projects/
├── app/                                  # Android 壳（极简，零第三方依赖）
│   ├── app/build.gradle                  # 只打包 liblan_core.so + 1 个 Activity
│   └── app/src/main/
│       ├── AndroidManifest.xml           # 单 Activity；权限见清单
│       ├── java/io/lanprojects/phone/
│       │   ├── MainActivity.java         # 启动 Rust daemon + WebView + 文件选择
│       │   └── RustEngine.java           # JNI：nativeStartUi / nativeStopUi
│       ├── jniLibs/arm64-v8a/liblan_core.so   # Rust 编译产物
│       └── res/                          # 图标 + 主题 + network_security_config
├── rust/lan-core/                        # 全部核心逻辑（Rust）
│   ├── Cargo.toml / Cargo.lock
│   ├── src/
│   │   ├── crypto.rs                     # X25519 / HKDF / AES-256-GCM / SAS
│   │   ├── wire.rs                       # LPF1 帧格式
│   │   ├── engine.rs                     # UDP 发现 + TCP 监听 + 校验 + 文件读写
│   │   ├── daemon.rs                     # 本地 HTTP 服务器 + 网页 + JSON API
│   │   ├── jni_bridge.rs                 # 启动/停止 daemon、直读文件描述符发送
│   │   ├── lib.rs
│   │   └── bin/lanp.rs                   # Windows/Linux/macOS 桌面端可执行文件
│   ├── ui/                               # 内嵌网页：index.html / app.js / style.css
│   ├── tests/engine_test.rs              # 6 项 host 测试
│   ├── examples/bench.rs                 # loopback 基准
│   └── build-android.ps1                 # 交叉编译 arm64 .so 并复制到 jniLibs
├── desktop/start-rust.bat                # 电脑端一键启动
├── README.md / ARCHITECTURE.md / updatelog.md
└── LICENSE
```

---

## 性能

- Rust 引擎本机回环实测（256MB，真实 TCP + X25519 + AES-256-GCM + 磁盘读写）：约 **400–450 MB/s**。
- 实际速度受 WiFi / 手机 CPU / 存储限制；没有 JS 加密、WebView 数据拷贝、WebSocket 中继或 Node 进程。

## 说明 / 限制

- **请使用同一版本。** 请及时更新 App 到最新版本，以获取更快的传输速度和最新修复。
- 一次发送一个文件；接收方需停留在页面并核对验证码；页面关闭/App 退出后不再被其他设备发现。
- **收到文件保存在哪里 / 需要存储权限吗？** 不需要存储权限。Android 10+ 通过 MediaStore 直接写入公共「下载」目录（Android 系统允许 App 写入自己创建的下载条目，无需任何权限）；Android 9 才需要传统的存储权限（仅此时申请，拒绝后仍会保存到 App 专属目录 `Android/data/io.lanprojects.phone/files/Download/Shared`）。电脑端保存在 `lanp.exe` 同目录的 `lan-projects-received`。
- 发送文件使用系统文件选择器（`ACTION_GET_CONTENT` 临时授权读取所选文件），不需要存储权限。
- 附近设备按每台设备的稳定实例 id 去重（WiFi/热点/多网卡多地址只显示一条）；本地页面在 `/api/state` 内容未变时不重绘 DOM，老手机更流畅。
- Android App 仅支持 `arm64-v8a`、Android 9+。
