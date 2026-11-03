# 声波 · ngy-audio-player

跨平台桌面音频播放器。Windows / macOS / Linux 同一套代码，界面用
[GPUI Kit](https://gpui-kit.com)（Zed 的 GPUI + gpui-component），音频走
Symphonia + 系统 ffmpeg 双层解码。

![界面](docs/screenshot.png)

## 能播什么

「所有已知音频格式」这句话在工程上需要拆成两层看：

| 层 | 实现 | 覆盖 |
| --- | --- | --- |
| 内置 | Symphonia（纯 Rust，无 C 依赖） | MP3 / MP2 / MP1、AAC（ADTS / M4A / MP4）、ALAC、FLAC、WAV、AIFF、CAF、Vorbis（OGG）、Matroska / WebM 里的音轨 |
| 兜底 | 系统 `ffmpeg` 子进程 | Opus、Speex、WMA、APE、WavPack、TTA、TAK、Musepack、DSD（DSF / DFF）、AMR、AC-3 / E-AC-3、DTS、RealAudio、AU、VOC、Wave64、tracker 模块，以及视频容器里的音轨 |

选择策略**不看扩展名**：先试内置解码器，它解不出来才落到 ffmpeg。原因是 `.ogg`
里既可能是 Vorbis 也可能是 Opus，按扩展名判会判错。

两条路径都会在打开时**试解第一块**才算成功 —— 只探测到容器头不代表能出声，
否则错误会被推迟到播放到一半才冒出来。

实测记录（`cargo test -p ngy-audio-engine --test formats -- --nocapture`）：

```
tone.aac        Symphonia   44100 Hz  1.231s      tone.opus       FFmpeg  48000 Hz  1.200s
tone.m4a        Symphonia   44100 Hz  1.231s      tone.spx        FFmpeg  48000 Hz  1.200s
tone_alac.m4a   Symphonia   44100 Hz  1.200s      tone.wma        FFmpeg  48000 Hz  1.161s
tone.flac       Symphonia   44100 Hz  1.200s      tone.wv         FFmpeg  48000 Hz  1.200s
tone.mp3        Symphonia   44100 Hz  1.200s      luckynight.ape  FFmpeg  48000 Hz  60.480s
tone.ogg        Symphonia   44100 Hz  1.200s      tone.ac3        FFmpeg  48000 Hz  1.219s
tone.wav        Symphonia   44100 Hz  1.200s      tone.tta        FFmpeg  48000 Hz  1.200s
tone.aiff       Symphonia   44100 Hz  1.200s      tone.amr        FFmpeg  48000 Hz  1.220s
tone.caf        Symphonia   44100 Hz  1.200s      tone.au         FFmpeg  48000 Hz  1.200s
tone.mka        Symphonia   44100 Hz  1.220s      tone.w64        FFmpeg  48000 Hz  1.200s
tone.3gp        Symphonia   44100 Hz  1.231s
```

（APE 这行用的是 ffmpeg 自己的测试文件：APE 只有解码器没有编码器，现场生成不出来，
下载命令见 [testdata/README.md](testdata/README.md)。）

## 测量、处理与导出

播放界面下方的频谱带一条峰值保持线；它右边是 EBU R128 响度表：

```
积分 -14.2   短时 -13.9   瞬时 -13.6   真峰 -0.3 dBTP
```

- 响度按 BS.1770 的 K 加权算，瞬时 400 ms、短时 3 s、积分带 -70 LUFS 绝对门限
  与 -10 LU 相对门限；真峰值用 4 倍加窗 sinc 过采样估样本间峰值。
- 读得到 ReplayGain 标签时按它校正音量（「播放」菜单可关）。带峰值标签的会顺手
  防削波。响度表测的是效果之后、推子之前的内容，拧音量不改变读数。
- 播放路径上有 10 段 EQ、压缩 / 限幅、噪声门、单声道下混（「播放 → 音频效果…」）。
  处理在音频回调里完成：不加锁、不分配，参数走原子量，拖动推子即时生效。
- 变速 0.5×–2×（「播放 → 播放速度」）。变速走 WSOLA 时间伸缩，**音调不跟着变**；
  1 倍速时伸缩器完全旁路，不占 CPU。
- 效果参数、变速、重放增益都写进设置文件，重启后还在。拖动推子时只改引擎，
  松手才写盘，一次拖动不会写几百遍文件。

「文件 → 波形与导出…」是轻量编辑，非破坏性——源文件不动，处理只发生在导出这一遍：

- 后台扫描出波形峰值缓存，用两个推子选区间；
- 增益、淡入、淡出、峰值归一化到 -1 dBFS；
- 导出选区为 WAV / FLAC / MP3 / OGG，或把整张列表按当前设置批量导出到一个目录。
  WAV 由本程序直接写；其余格式交给系统 ffmpeg 编码，没装或没带对应编码器时
  按钮会禁用并在面板里说明。

「文件 → 频谱修复…」是另一种编辑：把整条曲目摊成「时间 × 频率」的二维图，直接在
图上涂掉杂音，再由程序把涂掉的地方补回来。

- 分析默认 2048 点 STFT、Hop 取 1/4（4 倍重叠），可在 1024 / 2048 / 4096 之间换；
  频谱按 8 位 dBFS 存，每一列按**最大值**池化——缩到整曲也看得见咳嗽和爆音，
  平均池化会把它们抹平。
- 笔刷是时间 × 频率上的椭圆，能调大小、羽化、力度，涂和擦都行；撤销按笔画回放，
  不用为每一步存一张整图。
- 三种处理：**插值重建**在蒙版两侧的干净帧之间按 dB 插值幅度（整条频带都被涂掉时
  改从相邻频带借电平），相位按边界测到的相位增量逐帧外推，最后重叠相加；另外还有
  衰减和静音两种保守处理。
- 重建只覆盖蒙版那一段：Hann 窗在 4 倍重叠下窗平方和恒定，没涂到的地方与原音
  逐样本一致，修一处不会脏一片。
- 结果按帧号留在内存里（非破坏性）：试听会渲染一份临时 WAV 交给播放器做 A/B，
  导出直接写 WAV，源文件自始至终不动。

WAV 的 `bext` / `iXML` 附加块会被读出来，显示在曲目信息里（description、录制者、
时间参考、有无 iXML）。

编辑相关的内存全是按需的：不开「波形与导出」就不扫波形、不建缓存；关掉面板缓存
随之释放；导出缓冲只在导出那一次存在。也就是说只想听歌的用户，除了多出几 KB 的
参数结构，不会为编辑功能付出常驻内存。

环绕 / Atmos、AAF 交换、自动音准仍未做：环绕要改「统一 2 声道」这条内核约定，
后两项属于另一个产品形态。

## 多轨时间线

「视图 → 多轨时间线」切到时间线：多条轨道同时出声。输出流只在进这个视图时才打开，
切回播放列表就放掉，只听歌的人不为它付代价。

- 工具条「添加轨道…」把文件放进新轨道（从文件选，或从当前播放列表里挑），片段从 0 秒起；
  拖动片段可以改起点、跨轨，同轨相邻片段重叠时自动做等功率交叉淡化。
- 片段顶部两端的小方块拖出淡入淡出，右键可以精确输入秒数或清除；右键还能在播放头处
  切分、删除片段。轨道头上右键可以增益归零或删除轨道。
- 每轨有增益与声像推子，`M` / `S` 是静音与独奏；撤销、重做在「编辑」菜单。
- 「保存…」把工程写成 `.ngyproj`（UTF-8 JSON，能 diff、能手改），「打开…」读回来。
- 在标尺上横向拖动可以框出导出区间，工具条的「清除选区」回到整条时间线。
- 「导出工程…」把整条时间线（或框出的区间）离线混出来。渲染和实时播放共用同一套混音器，
  听到什么就导出什么；边算边写盘，长工程不会先把整首歌攒进内存。格式按保存框里选的
  扩展名走：WAV（16 bit 立体声）由本程序直接写，FLAC / MP3 / OGG 交给系统 ffmpeg，
  没装 ffmpeg 时只给 WAV。导出中工具条显示百分比、可以取消，失败或被取消都不会留下
  半截文件。

## ffmpeg 是可选的

没装 ffmpeg 时，内置那批格式照常播，界面顶部会明说「未装 ffmpeg，部分格式不可用」。
装法：

- Windows：`winget install Gyan.FFmpeg`，或把 ffmpeg 解压到 `C:\ffmpeg\bin`
- macOS：`brew install ffmpeg`
- Ubuntu/Debian：`sudo apt install ffmpeg`

程序按这个顺序找：环境变量 `NGY_AUDIO_FFMPEG` → `PATH` → 各平台常见安装目录。
找到之后会真跑一次 `ffmpeg -version` 验证，同名但不可执行的文件不算。

## 构建与运行

```bash
cargo run --release                 # 空界面，拖文件进去
cargo run --release -- a.mp3 b.flac # 直接播
```

程序同一时间只允许开一个：再次启动（包括双击音频文件）不会新开窗口，而是把文件
交给已在运行的那个，并把它提到前台。

三平台都能 `cargo build --release`；Windows 需要 MSVC 工具链，Linux 需要
`libasound2-dev`（cpal 的 ALSA 后端）。

Windows 产物静态链接 MSVC 运行时（`.cargo/config.toml` 里的 `+crt-static`），
所以 `target\release\ngy-audio-player.exe` 不依赖 VC++ 运行库，单个 exe 直接拷到
干净机器或 Windows Sandbox 里都能启动，代价是体积略大。沙箱里一般没有 ffmpeg，
只有内置 Symphonia 那批格式能播。

## 设为默认播放器（仅 Windows）

「设置」菜单里的「设为默认音频播放器…」会把本程序登记到当前用户
（`HKCU`，不需要管理员权限）：65 种音频格式进入「打开方式」，同时也出现在系统默认
应用页里。登记完会自动打开
声波那一页 —— 还要在那里把这些格式设成用声波打开，才真正生效。Windows 8 之后不允许
程序代写 `UserChoice`，代写属于劫持，系统升级后还会失效，所以这里只登记、不硬设
（见 [ADR 0007](docs/adr/0007-register-but-never-force-default.md)）。

视频容器（`mp4`、`mkv`、`avi` 等 18 个）不在登记范围：它们能放出声音，但不该把
默认程序抢走。菜单项会显示「已登记 / 已默认 n/65 / 已是默认」，再点一次可以「取消登记」。
同一个菜单里还有：「打开系统默认应用设置」、「移除本程序的文件关联」，以及
「启动时自动维护关联」（开启时每次启动幂等重写登记，顺手把注册表里的 exe 路径刷新成
当前路径；设置存在 `%APPDATA%\ngy-audio-player\settings.txt`）。

不想逐项点系统设置的话，确认层里还有一个 **「直接设为默认」**：程序自己算 `UserChoice`
的哈希直接写注册表，一次覆盖全部 65 种。它绕过了 Windows 的默认程序保护，系统大版本
更新后可能失效（表现是双击又弹选择框，届时回到系统设置点一次即可），详见
[ADR 0008](docs/adr/0008-force-default-is-an-explicit-opt-in.md)。

## 快捷键

| 键 | 作用 |
| --- | --- |
| `空格` | 播放 / 暂停 |
| `←` / `→` | 后退 / 前进 5 秒 |
| `↑` / `↓` | 音量 ±5% |
| `n` / `p` | 下一首 / 上一首 |
| `Delete` | 从列表移除当前曲目 |

## 歌词

播放时在音频旁边找同名歌词（`song.flac` → `song.lrc`，其次 `song.srt`），找到就自动
显示并跟着播放位置高亮，点任意一句可以直接跳过去；没有歌词也可以从「文件 → 加载
歌词…」或歌词面板右上角的按钮手动挑一份。CUE 分轨会按窗口裁掉窗口外的行，并把时间
换算到这一首的 0 起点。

两种格式按内容判断，不看扩展名：

- LRC：`[mm:ss]`、`[mm:ss.x/xx/xxx]`、`[mm:ss:xx]`、一行多个时间戳、`[offset:±ms]`；
  没带时间轴的纯文本整份显示，不高亮。
- SRT：按块取开始时间；一块里的多行并成一段整体高亮，`<i>` / `{\an8}` 这类排版
  标签会被去掉。

UTF-8 与 GBK / GB18030 编码都能读。只认旁挂文件，不读标签里的内嵌歌词。

## 结构

```
crates/app/              界面层（crate 名依旧是 ngy-audio-player）
  src/ui/player_view/    列表 / 封面 / 进度 / 时间线 / 波形与导出面板
  src/ui/                频谱柱、封面等部件
  src/shell/             窗口、菜单、文件关联
  assets/                图标与 Windows 资源文件
crates/audio/            音频内核（不依赖 GPUI，可单独测试）
  src/decode/            两条解码路径，统一成 2 声道交错 f32
  src/resample.rs        设备采样率不一致时做 FFT 重采样
  src/spectral/          STFT、频谱图、笔刷蒙版与频域插值重建
  src/export.rs          按选区 / 增益 / 淡化写出 WAV，流式写入器也在这里
  src/output.rs          cpal 输出 + 无锁环形缓冲
  src/state.rs           音频线程与 UI 之间唯一的共享面（原子量）
  src/engine.rs          线程模型与状态机
crates/daw/              多轨工程内核（不依赖 GPUI，可单独测试）
  src/project/           工程 / 轨道 / 片段的纯数据模型与 .ngyproj 读写
  src/engine/            混音、传输控制与离线渲染
  src/time.rs            帧与秒的换算
```

根 `Cargo.toml` 只是工作区的虚拟清单，源码都在 `crates/` 下。

线程模型一句话：**解码线程写、音频回调读，中间只有一个环形缓冲**。回调里不加锁、
不分配、不做 IO；位置时钟由回调按「实际写出的帧数」推进，所以暂停时进度条不会自己走。

## 已知边界

- `cargo test` 里的格式测试依赖 `testdata/` 样本；没有样本时测试会打印一句跳过。
- 每个文件算一条曲目：CUE 整轨还不能分轨，整轨就是一条很长的曲目。
- 5.1 / 7.1 素材只播前两声道，中置、环绕、低频不出声。
- 每次切歌都会清空缓冲，跨文件做不到无缝（gapless）。
- 设备热插拔（拔耳机）只在控制台打日志，不会自动重建音频流。
- 频谱修复一次最多 60 秒 / 6 万帧（帧 × 频段各占一个字节，再长就吃内存）；
  超长素材要先切段。它也只在单曲上工作，不进多轨工程。
- 导出 WAV 受 RIFF 的 4 GB 上限约束：48 kHz 立体声约 6.2 小时，超了在渲染前就报错。
  压缩格式不落中间文件（PCM 直接从管道交给 ffmpeg），没有这个限制。
- 只播本地文件：不接网络流，运行时也不联网（不检查更新）。
- 不做位精确输出（独占模式、DSD 原生），始终走系统默认设备与系统混音。
- 没有曲库视图：不扫描文件夹建索引。
- 歌词只认旁挂 `.lrc` / `.srt`；没有 ReplayGain、EQ、变速变调，也不能写回标签。
- MIDI 需要音源合成，ffmpeg 也放不出来，不在支持范围。
- 以上哪些会在 v1 内修掉、哪些明确不做，见 [docs/v1-scope.md](docs/v1-scope.md)。
