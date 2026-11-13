# 构建

从干净仓库到可发布的产物。日常改代码只需要 `cargo run --release`；本文覆盖
「第一次构建」「为什么带一份 ffmpeg」「产物怎么打包」。

## 前置条件

| 项目 | 要求 |
| --- | --- |
| Rust | 当前 stable（edition 2024）。开发环境用的是 1.97 |
| Windows | MSVC 工具链 + Windows SDK（VS Build Tools 里勾「使用 C++ 的桌面开发」） |
| Linux | `libasound2-dev`（cpal 的 ALSA 后端） |
| macOS | Xcode Command Line Tools |
| ffmpeg | **不需要**装。发布包自带一份，开发期没有也能构建 |

ffmpeg 不是构建依赖：它不参与编译，只是运行期调用的子进程。构建时唯一相关的一步
是把 `vendor/ffmpeg/` 里准备好的二进制**复制**到产物目录。

## 第一次构建

```bash
git clone <repo> && cd ngy-audio-player

# Windows：下载内置 ffmpeg 到 vendor/ffmpeg/windows-x86_64/（只需一次）
powershell -ExecutionPolicy Bypass -File scripts/fetch-ffmpeg.ps1

cargo build --release
```

产物在 `target/release/`。跳过第一步也能构建成功，只是会看到一条警告：

```
warning: ngy-audio-player@0.1.0: 没有内置 ffmpeg（...\vendor\ffmpeg\windows-x86_64 不存在）
```

不带内置 ffmpeg 的产物只能在装了 ffmpeg 的机器上播冷门格式，不适合发布。

## 内置 ffmpeg 是怎么工作的

分三步，彼此独立：

1. **准备**：`scripts/fetch-ffmpeg.ps1` 下载 BtbN 的 **LGPL 静态构建**，只留
   `ffmpeg.exe`，连同 `LICENSE.txt` 和 `SOURCE.txt`（来源 + SHA256 + 源码获取方式）
   放进 `vendor/ffmpeg/windows-x86_64/`。该目录在 `.gitignore` 里——二进制不进版本库。
2. **复制**：`crates/app/build.rs` 在 `PROFILE=release` 时把这些文件复制到
   `target/release/`（即 exe 旁边）；缺失只警告，不中断构建。debug 构建跳过这一步。
3. **查找**：运行时按 `NGY_AUDIO_FFMPEG` → **exe 同目录** → PATH → 各平台常见目录
   的顺序找，并且真跑一次 `-version` 才算找到。发布包里内置那份排在最前，所以用户
   机器上装过什么 ffmpeg 都不影响结果；PATH 只在没有内置时才兜底（开发期就属于这种）。

### 为什么必须用静态构建

动态版（`-shared`）的 `ffmpeg.exe` 只有几百 KB，真正的代码在 `avcodec-60.dll` 那一排
文件里。把它单独复制到 `target/release/` 会因为找不到 dll 而根本起不来。静态构建的
`ffmpeg.exe` 约 130 MB，复制过去就能跑。

**不要**用系统里现成的 ffmpeg 当内置（比如 winget 装的那份），很可能就是 shared 版。

### 为什么是 LGPL，为什么没有 libmodplug

项目承诺「装完即可播放」，但也要能分发：内置的是不带 `--enable-gpl` 的构建，
随包附 LGPL 文本与源码获取方式（见 [ADR 0001](../adr/0001-bundle-lgpl-ffmpeg.md)）。

代价是这类构建通常**不含 libmodplug**，所以 `.mid` 解不出来（该构建里有
libopenmpt / libgme，tracker 模块和游戏音乐仍可播）。`NGY_AUDIO_FFMPEG` 指向一个带
libmodplug 的 ffmpeg 时能播 MIDI，但发布包的默认形态不行。

### 其他平台

脚本目前只处理 Windows。Linux / macOS 手工准备同名目录即可，`build.rs` 不看来源：

```
vendor/ffmpeg/linux-x86_64/ffmpeg      # 目录名 = <target-os>-<target-arch>
vendor/ffmpeg/macos-aarch64/ffmpeg
```

macOS 上这个二进制必须与应用一起签名，否则 hardened runtime 下起不了子进程。

### 为什么不带 ffprobe

`ffprobe` 和 `ffmpeg` 差不多大（各 130 MB），而它只用来给「标签里没有时长」的文件
补一个时长，缺了不影响播放，最多是某些文件列表里不显示总时长。真要带：
`scripts/fetch-ffmpeg.ps1 -WithProbe`，`build.rs` 发现有就会一起复制。

## 产物清单

`target/release/` 里与发布相关的就是四个文件：

| 文件 | 体积 | 说明 |
| --- | --- | --- |
| `ngy-audio-player.exe` | 约 39 MB | 已静态链接 MSVC 运行时，不依赖 VC++ 运行库 |
| `ffmpeg.exe` | 约 130 MB | LGPL 静态构建，内置优先使用 |
| `LICENSE.txt` | 7 KB | ffmpeg 的许可文本 |
| `SOURCE.txt` | < 1 KB | ffmpeg 来源、SHA256 与源码获取方式 |

打包就是把这四个放进同一个目录（或安装器的同一层）。合计约 170 MB。

想固定版本、让构建可复现，把下载时的 SHA256 记在脚本参数里：

```bash
powershell -ExecutionPolicy Bypass -File scripts/fetch-ffmpeg.ps1 `
  -Sha256 B7025EF2A66B4CFC799B6A66C4667256E36D1F14D1418DD48FED3B08670C3881
```

（这个哈希对应 2026-11-12 的 `ffmpeg-master-latest-win64-lgpl.zip`；换 `-Url` 换版本
时要同步换哈希。）

## 构建后自查

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

格式相关的端到端测试需要 `testdata/` 样本（生成命令见
[testdata/README.md](../../testdata/README.md)），样本缺失时打印跳过。

手动确认内置 ffmpeg 真的可用：

```bash
target/release/ffmpeg.exe -hide_banner -i testdata/tone.opus -f null -
```

能打出 `Input #0, ogg, ...` 就说明这份二进制可用；报 `Invalid data` 说明复制错了文件
（多半是 shared 版缺 dll）。

## 常见问题

**构建成功但产物里没有 ffmpeg.exe**
`vendor/ffmpeg/<平台>/` 不存在，或者构建时是 debug profile（后者正常，不复制）。
看构建输出里有没有上面那条 `cargo:warning`。

**复制失败：文件正被使用**
上一次跑的程序还在播放（ffmpeg 子进程没退），或者杀软正在扫描。关掉播放器再构建。

**PowerShell 报「字符串缺少终止符」**
脚本是 UTF-8，而 PowerShell 5.1 对没有 BOM 的脚本按系统代码页解释，中文会乱码。
仓库里的脚本带 BOM；如果你改过它，确认 BOM 还在：

```bash
python -c "import pathlib;p=pathlib.Path('scripts/fetch-ffmpeg.ps1');print(p.read_bytes()[:3])"
```

输出 `b'\xef\xbb\xbf'` 才算正常。

**`cargo build` 报 os error 1455（页面文件太小）**
`.cargo/config.toml` 已经把并行度限制为 6 路；同时开着别的重编译任务时仍可能撞上，
关掉一些再试。
