<div align="center">

# sonata-tui

**轻量、纯 Rust 的跨平台终端音乐播放器 — 整合网易云音乐、酷狗概念版与本地音乐。**

[![Version](https://img.shields.io/badge/version-v2.0.0-58a6ff?style=flat-square)](https://github.com/lentikr/sonata-tui/releases)
[![Rust](https://img.shields.io/badge/rust-pure%20Rust-dea584?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/badge/license-MIT-3fb950?style=flat-square)](LICENSE)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20Windows-8957e5?style=flat-square)](#安装与构建)

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/screenshot-main.png" width="100%" alt="sonata-tui 主界面" /><br />
      <sub>主界面</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/screenshot-fullscreen.png" width="100%" alt="sonata-tui 全屏播放" /><br />
      <sub>全屏播放</sub>
    </td>
  </tr>
</table>

</div>

`sonata-tui` 是一款以**低内存占用、零 C/FFmpeg 依赖、高响应度鼠标+键盘交互**为核心目标的终端音乐播放器，基于 `ratatui` + `symphonia` + `cpal` + `rustfft` + `lofty` 构建。

---

更新记录见 [CHANGELOG.md](CHANGELOG.md)；音频引擎复现步骤、实机试听与 `SONATA_AUDIO_LOG` 诊断字段见 [工程审查与试听指南](docs/engineering-review.md)。

## 核心特性

- **纯 Rust，零 C/FFmpeg/OpenSSL 依赖**：TLS 使用 `rustls`，音频解码使用 `symphonia`，标签/内嵌歌词与封面使用 `lofty`，在 Linux 与 Windows 下均可静态构建为单个轻量二进制。
- **三音源统一体验**：
  - 网易云音乐（扫码登录、排行榜、每日推荐、私人漫游、推荐歌单、用户歌单、跨源回退）
  - 酷狗概念版（扫码登录、每日自动领取概念版 VIP、排行榜、推荐歌单、收藏歌单、歌词 KRC 自动转 LRC）
  - 本地音乐（手动配置目录、全部歌曲 / 专辑 / 歌手 / 文件夹浏览、纯 Rust 流式解码）
- **跨音源「歌单」混排**：支持将网易云、酷狗概念版与本地曲目自由加入同一自定义歌单与播放队列，按 `(provider, id)` 自动去重；单音源与混合歌单使用不同彩色图标区分。
- **统一彩色 Nerd Font 徽章**：
  - 网易云音乐：红色音符 `\u{f001}`（Unicode 回退：`♪`）
  - 酷狗概念版：蓝色圆圈 K `\u{f0c0a}`（Unicode 回退：`K`）
  - 本地音乐：经典蓝色文件夹 `\u{f07b}`（Unicode 回退：`L`）
  - 混合/空自定义歌单：`\u{f0cb8}`（Unicode 回退：`♫`）
  - 顶栏右上角常驻 `<图标> <平台名>` 图例，音源切换弹窗（`s`）同步展示。
- **低内存文件流式解码**：命中缓存或播放本地文件时直接向 `symphonia` 传入文件流；在线下载时边下边落盘，避免将整首 FLAC/MP3 驻留在内存中。
- **7 种实时频谱可视化 + 全屏播放视图（`f`）**：内置纯 Rust FFT 频谱分析器（柱状、示波器、圆环、粒子等模式），全屏模式支持平滑滚动歌词与独立布局调节。
- **Yazi 风格多选与统一操作**：主列表、侧边栏、搜索（`Ctrl+f`）、队列（`l`）统一支持 `m` 开关多选、`Space` 勾选并下移（不误触暂停）、`*` 收藏、`a` 加入歌单（歌单/专辑支持异步拉取曲目并去重）。
- **四档响应式布局与 `Tab` 抽屉**：宽屏三栏（侧边栏 + 主列表 + 歌词）→ 中屏自动收起侧边栏 → 窄屏仅保留主列表 → 极小窗口友好提示；侧边栏自动隐藏时按 `Tab` 呼出/收起悬浮抽屉。
- **内置纯 Rust 多选 TUI 文件夹选择器**：设置（`;`）中按 `a` 打开，支持在 Fedora Wayland、SSH 与 Windows 下直接浏览、多选并批量导入本地音乐目录。
- **桌面集成**：Linux 支持 MPRIS D-Bus 媒体控制（支持在线封面及本地内嵌/同目录封面 `file://` 上报，带 `[g]` 开关），支持跟随 **Noctalia v5** 与 GTK / Pywal / Qt6CT / Matugen 配色主题动态热切换。

---

## 安装与构建

### 1. 下载预编译可执行文件

前往 [Releases](https://github.com/lentikr/sonata-tui/releases) 直接下载对应平台的**单文件可执行程序**（无需解压）：

- **Linux x86_64**：`sonata-tui-v2.0.0-linux-x86_64`
- **Windows x86_64**：`sonata-tui-v2.0.0-windows-x86_64.exe`

赋予执行权限后即可运行（也可移动到 `PATH` 目录中全局调用）：

```bash
# Linux
chmod +x sonata-tui-v2.0.0-linux-x86_64
./sonata-tui-v2.0.0-linux-x86_64
```

```powershell
# Windows
.\sonata-tui-v2.0.0-windows-x86_64.exe
```

### 2. 从源码构建

需要 Rust stable 工具链（MSRV 1.85+）。Linux 下 `cpal` 需要 ALSA 开发头文件（`libasound2-dev` / `alsa-lib-devel`）。

```bash
# 运行全部单元测试
cargo test --workspace --locked

# 构建 Linux 正式版
cargo build -p sonata-tui --release
./target/release/sonata-tui --version
```

### 3. 交叉编译 Windows 版本（在 Linux 上）

```bash
# 需安装 mingw-w64 与 x86_64-pc-windows-gnu 目标
rustup target add x86_64-pc-windows-gnu
cargo build -p sonata-tui --release --target x86_64-pc-windows-gnu
```

产物位于 `target/x86_64-pc-windows-gnu/release/sonata-tui.exe`。

---

## 终端与字体推荐

- **推荐终端**：Ghostty、Kitty、WezTerm、Windows Terminal（也完美兼容 `tmux` 与 SSH 会话——程序不再依赖 Kitty 图形协议转义）。
- **推荐字体**：任意 **Nerd Fonts v3** 等宽字体（如 `JetBrainsMono Nerd Font`、`Hack Nerd Font`、`Maple Mono NF`），可完整渲染：
  - `nf-md-alpha_k_circle` (`\u{f0c0a}`) — 酷狗概念版
  - `nf-md-playlist_music` (`\u{f0cb8}`) — 混合/空自定义歌单
  - `\u{f001}` — 网易云音乐
  - `\u{f07b}` — 本地音乐
- **无 Nerd Font 回退**：在设置（`;`）中按 `i` 切换为 **Unicode** 图标模式，所有徽章均保持 2 列严格对齐（`♪` / `K` / `L` / `♫`）。

---

## 快捷键一览

### 全局与播放控制

| 按键 | 功能 |
| --- | --- |
| `Space` | 播放 / 暂停（多选模式下改为勾选并下移一行） |
| `←` / `→` | 快退 / 快进 5 秒（`Shift` 为 20 秒） |
| `s` | 打开音源切换弹窗（酷狗概念版 / 网易云音乐 / 本地音乐） |
| `q` | 切换音质弹窗（标准 / 高品 / 无损 / Hi-Res） |
| `Ctrl+f` | 打开搜索弹窗 |
| `l` | 打开播放队列弹窗 |
| `f` | 切换全屏播放视图 |
| `;` | 打开设置弹窗（主题、图标、酷狗VIP领取、缓存、换源、本地目录） |
| `?` | 打开帮助弹窗 |
| `Q` / `Ctrl+c` | 退出（自动清理并保存播放进度与队列） |

### 焦点、布局与侧边栏

| 按键 | 功能 |
| --- | --- |
| `Tab` | 宽屏：侧边栏 ↔ 主列表切换焦点；窄屏自动隐藏时：呼出 / 收起侧边栏抽屉 |
| `t` | 侧边栏可见（或抽屉打开）时切换 **发现 ↔ 歌单** |
| `Ctrl` + 鼠标滚轮 | 上下调整主面板与频谱的边界（全屏模式下独立控制全屏分割比例） |
| `#` | 切换当前列表行号显示 |
| `/` | 列表内实时筛选（支持纯 Rust `ib-pinyin` 拼音全拼 / 简拼 / 多音字 / 中英混输） |
| `[` / `]` | 上一页 / 下一页（按真实视口行数翻页） |

### 多选、收藏与歌单管理（Yazi 风格）

| 按键 | 功能 |
| --- | --- |
| `m` | 开关多选模式（进入不自动选中，退出清空选择） |
| `Space`（多选模式） | 勾选/取消当前项并下移一行（不暂停播放；侧边栏父级标题不可多选） |
| `M` | 全选 / 取消全选当前列表可选项 |
| `Esc`（多选模式） | 退出多选并清空，不关闭当前弹窗或视图 |
| `*` | 收藏/加星（曲目加星；歌单/专辑收藏到「歌单」） |
| `a` | 加入自定义歌单（歌单/专辑会异步拉取曲目并按 `(provider, id)` 去重） |
| `n` | 在「歌单」侧边栏新建自定义歌单 |

### 设置（`;`）与本地文件夹选择器

| 按键 | 功能 |
| --- | --- |
| `t` / `i` / `g` / `f` / `v` | 切换主题 / 图标模式（NF ↔ Unicode） / MPRIS 封面 / 跨源自动回退 / 酷狗VIP领 |
| `←` / `→` | 调整本地音频缓存上限 |
| `x` | 清理缓存（清空音频与歌词缓存） |
| `a` | 打开内置多选 TUI 文件夹选择器 |
| `d` / `r` | 移除选中目录 / 立即重新扫描全部本地目录 |
| 选择器内 `↑`/`↓` · `Enter` · `Backspace` | 移动 · 进入子目录 · 返回上级目录 |
| 选择器内 `Space` · `Ctrl+S` · `/` · `Esc` | 多选并下移 · 确认添加并扫描 · 直接输入路径 · 取消 |

---


## Noctalia v5 动态主题

`sonata-tui` 原生支持 **Noctalia v5** 配色热重载（基于文件 `mtime` 自动检测，切换壁纸/调色板/明暗模式后约 3 秒内自动刷新，无需重启）。

1. 将本仓库中的 [`contrib/noctalia/sonata-tui.json`](contrib/noctalia/sonata-tui.json) 复制到 `~/.config/noctalia/templates/sonata-tui.json`。
2. 在 `~/.config/noctalia/templates.toml` 中添加：

```toml
[templates.sonata-tui]
input_path = "~/.config/noctalia/templates/sonata-tui.json"
output_path = "~/.config/sonata-tui/noctalia-colors.json"
```

3. 在 `sonata-tui` 中按 `;` 打开设置，按 `t` 将主题切换为 **`Noctalia v5`**。

同时兼容读取 `$NOCTALIA_CONFIG_HOME/colors.json` 与 `~/.config/noctalia/colors.json`（支持扁平语义键如 `primary` / `on_primary` / `surface` 以及 Noctalia v5 `mPrimary` / `mOnPrimary` / `mSurface` 与 `dark`/`light` 嵌套格式）。若文件不存在或解析失败（包括 Windows 环境），会自动回退到内置薄荷绿主题。

---

## 配置与本地音乐

- **配置与状态目录**（遵循各平台标准路径）：
  - **Linux**：`~/.config/sonata-tui/` 与 `~/.cache/sonata-tui/`
  - **Windows**：`%APPDATA%\sonata-tui\` 与 `%LOCALAPPDATA%\sonata-tui\`
  - 包含会话配置、设备标识、自定义「歌单」与播放进度；所有运行时文件均已列入 `.gitignore`。
- **本地音乐目录**：程序**不会**默认自动扫描 `~/Music`。请按 `;` 打开设置，按 `a` 通过文件夹选择器手动添加目录并扫描。
- **歌词优先级**：严格优先读取同目录同名 UTF-8 `.lrc` 文件，若不存在再读取音频内嵌歌词标签。
- **本地封面（MPRIS）**：自动提取内嵌封面（优先 `CoverFront`，缺失时回退至首张图片）缓存到 `<cache>/covers/`，无内嵌封面时回退至同目录 `<文件名>.*` / `cover.*` / `folder.*`，并以 RFC 3986 编码的 `file://` URI 上报给 MPRIS。
- **音频诊断日志**：默认关闭；需要排查偶发短顿时可设置环境变量 `SONATA_AUDIO_LOG=/path/to/sonata-audio.log`（不记录歌名、URL、路径或账号信息）。
- **支持的纯 Rust 解码格式**：`mp3` / `mpa`、`flac`、`aac`、`alac`、`ogg` / `vorbis`、`wav`、`aiff`、`caf`、`isomp4` (`m4a`)、`mkv`、`pcm` / `adpcm`。*（注：暂未包含 `symphonia-opus` 解码。）*

---

## 许可证与免责声明

本项目基于 [MIT License](LICENSE) 开源。

本项目仅用于个人学习、终端 UI 实践与协议互操作研究，不提供任何绕过 VIP 付费墙或 DRM 保护的功能。使用第三方在线音乐服务时，请遵守对应平台的服务条款与当地法律法规；播放与分享内容请支持正版。
