# 更新日志

本文件基于 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 规范，自 `v2.0.0` 起按版本维护。

## [2.0.0] - 2026-12-26

### 新增
- **音频诊断日志（默认关闭）**：支持通过环境变量 `SONATA_AUDIO_LOG` 输出仅在计数变化或切歌时记录的诊断信息（`underruns`、`missing_frames`、`late_callbacks`、`device_errors`、`skipped_packets`、`headless`），不记录歌名、URL、路径或账号数据。
- **工程审查与离线验证工具**：新增 `docs/engineering-review.md`、`tools/offline_tests.rs`、`tools/compare_pcm.rs` 与 `crates/audio/tests/playback.rs` 集成测试。

### 优化
- **音频播放引擎重构**：`PcmRingBuffer` 改用纯原子存储与绝对游标（消除裸指针拷贝，seek 丢弃旧数据不再依赖消费者先行清空）；移除 `cpal` 回调内临时 `Vec` 扩容，统一限幅/音量/格式转换并加入 120 ms / 双周期预填与曲尾排空等待。
- **解码与重采样**：`decoder.rs` 改用可复用 `SampleBuffer` 支持高位深解码结果；线性重采样改用整数相位并在真 EOF 时补齐最后一个插值区间；频谱 FFT 移出解码线程并改为按播放游标采样，关闭频谱时跳过 FFT。
- **并发与持久化**：后台仅准备 `PreparedTrack`，主线程核对请求代数后再提交播放，避免切歌时旧请求抢播或旧 EOF 抢占新选择；下载与 JSON 状态保存统一走同目录唯一临时文件原子落盘，缓存淘汰跳过进行中的 `.part` 文件；播放状态通过单一 `StateWriter` 后台任务串行写入。
- **大列表渲染与 MPRIS 节流**：主列表、队列、专辑与侧栏仅格式化可见窗口行，侧栏改为借用歌单避免逐帧深拷贝；MPRIS 新增 `should_update` 节流，常规进度约 200 ms 更新一次（暂停/换曲/封面开关切换即时刷新）。
- **CI 发布产物**：GitHub Releases 改为直接发布带平台与架构后缀的裸单可执行文件（`sonata-tui-v2.0.0-linux-x86_64` 与 `sonata-tui-v2.0.0-windows-x86_64.exe`），不再打 `.tar.gz`/`.zip` 包；并新增 `--locked` 与 `sonata-audio --no-default-features` 测试门禁。

### 修复
- **随机播放**：改用 `rand::thread_rng()` 均匀选取非当前曲目，修复原固定步长及两首歌时反复选中同一首的问题；结合不可播扫描逻辑避免重复尝试并保持 `play_history` 干净。
- **LRC 时间戳溢出**：`parse_timestamp` 改用checked算术，防止异常超长时间戳导致歌词解析失败或溢出。
- **无设备时钟与切歌保护**：无声卡模式下暂停/预填不再计入播放时长；清理 `--no-default-features` 编译期 `dead_code` 警告（全模式 0 warnings）。
