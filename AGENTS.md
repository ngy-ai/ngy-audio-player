# AGENTS.md

本文件是 AI / 自动化 agent 在本仓库工作时的约定。用户当次指令优先于本文件，
本文件优先于通用习惯。

## 项目概览

「声波」是一个跨平台桌面音频播放器，Rust 2024 edition。

- 界面：`gpui-kit`（Zed 的 GPUI + gpui-component）。
- 音频内核：独立 crate `ngy-audio-engine`（`crates/audio`），**不依赖 GPUI**。
- 多轨时间线：独立 crate `ngy-daw`（`crates/daw`），工程存成 `.ngyproj`，
  导出走离线渲染；解码、重采样、输出都复用音频内核。
- 解码：Symphonia 内置解码优先，系统 `ffmpeg` 子进程兜底；选择后端靠实际试解，
  不看扩展名。
- 输出：cpal，统一成 2 声道交错 `f32`，必要时做 FFT 重采样。

## 目录结构

```
crates/app/             界面层：app、列表 / 封面 / 进度 / 传输控制 / 频谱
crates/app/assets/      应用图标与 Windows 资源文件（build.rs 编译进 exe）
crates/app/src/         lib + bin，crate 名仍是 ngy-audio-player
crates/audio/           音频内核：decode、resample、output、input、state、export、meta
crates/audio/tests/     真实格式解码测试、真实设备播放 / 录音测试
crates/daw/             多轨工程内核：project、engine（混音 / 传输 / 录音 / 离线渲染）、
                        edit、plugin（CLAP 宿主）、segments、time
crates/daw/tests/       工程的端到端测试：离线渲染、自动化、重定位、真机播放 / 录音
testdata/               测试样本，音频文件不入库（见 testdata/README.md）
scripts/shot.py         Windows 窗口截图 / 点击辅助脚本
scripts/fetch-ffmpeg.ps1 把内置 ffmpeg 下到 vendor/ffmpeg/（发布构建用）
docs/                   设计说明、ADR（`docs/adr/`）与截图等文档资源
```

根 `Cargo.toml` 是虚拟工作区清单（成员是 `crates/app`、`crates/audio`、
`crates/daw`，profile 配置也在这里），根目录不放源码。

## 常用命令

```bash
cargo run --release                  # 空界面，拖文件进去（等价 -p ngy-audio-player）
cargo run --release -- a.mp3 b.flac  # 直接播放
cargo build --release                # 会把 vendor/ffmpeg 里的 ffmpeg 复制到 target/release
cargo test --workspace
cargo test -p ngy-audio-player
cargo test -p ngy-audio-engine
cargo test -p ngy-audio-engine --test formats -- --nocapture
cargo test -p ngy-audio-engine --test playback -- --nocapture
cargo test -p ngy-daw
cargo test -p ngy-daw --test render -- --nocapture
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
```

- Windows 需要 MSVC 工具链；Linux 需要 `libasound2-dev`。
- 格式测试依赖 `testdata/` 样本，样本生成命令见 `testdata/README.md`；
  样本缺失时会跳过。播放测试需要真实音频设备，无设备时自动跳过。
- 改音频内核后至少跑对应 crate 的测试；改格式支持后跑 `--test formats`
  并检查每个样本实际走的后端。

## 架构与实现约束

1. `crates/audio` 不得依赖 GPUI，必须能在无界面环境下测试和复用。
   `crates/daw` 同理：它只依赖 `crates/audio`，不反过来让音频内核认识工程概念。
2. 解码结果统一为 2 声道交错 `f32`；采样率与设备不一致时在引擎内重采样。
3. 不按扩展名决定解码后端：先试 Symphonia，失败再落到 ffmpeg；错误的返回信息
   应同时包含两条路径的原因。
4. 音频回调里不加锁、不分配、不做 IO。UI 与音频线程之间通过 `state.rs` 的
   原子量和无锁环形缓冲通信；改动线程模型时保持这一点。
5. UI 只通过 `Player` 的公开接口操作播放，不直接碰线程、缓冲或解码器。
6. ffmpeg 是可选依赖：未安装时内置格式仍要能播，界面要明确提示。
7. 不要为了小功能引入新的原生依赖；优先使用现有库（Symphonia、cpal、rubato、
   lofty、ringbuf、rustfft、image、rfd）。
   **唯一例外**（`docs/adr/0010-exclusive-output.md`）：已经在本仓库依赖树中、
   且**按目标平台条件编译**的平台绑定可以写进 `crates/audio`，用于独占输出
   （目前是 `[target.'cfg(windows)'.dependencies] windows`）。不新增要三平台
   打包的原生产物；独占失败一律回退共享。
8. 唯一允许「运行期动态加载」的例外是插件宿主（见
   `docs/adr/0009-plugin-host.md`）：只做 CLAP，加载 `*.clap`，不静态链接任何插件
   SDK，也不让插件概念漏进 `crates/audio`。插件实例只活在混音线程，cpal 回调照旧
   不碰插件。

## 文件规模与拆分

单个源码文件不得超过约 **700 行**。大文件既难读也难改，工具读一次就吃掉上下文。

- 超过就按职责拆成子模块，不要继续往上堆：新增代码时如果目标文件已经接近这个上限，
  先拆再改；拆分提交和功能提交要分开 `git commit`。
- 现状提醒（2026-11-17 实测，按 `wc -l`）：全部源码都在 600 行以内，最大的 565 行，
  没有文件需要「先拆再改」了；下次堆到 550 以上就该留神：
  `crates/daw/src/plugin/tests.rs`（565）、
  `crates/app/src/ui/player_view/timeline_markers.rs`（560）、
  `crates/daw/src/engine/run.rs`（557）、
  `crates/app/src/ui/player_view/tests/automation.rs`（555）、
  `crates/app/src/ui/player_view/tests/mixer.rs`（522）。
  已经拆过的几处可作参考：`crates/audio/src/export/`（`mod.rs` 332 + `format` /
  `wav_sink` / `tests`）、`crates/audio/src/state/`（`types` / `shared` / `load` / `tests`）、
  `crates/app/src/ui/player_view/`（`timeline_edit` 留下撤销栈与同步，片段 / 轨道动作在
  `timeline_clip_ops`，工程的存开在 `project_files`，每拍的工作在 `tick`）、
  `crates/daw/src/engine/mixer/`（界面状态对账在 `ui_sync`，效果槽的参数表与单测在
  `effect/`）、`crates/daw/src/project/model/project/`（聚合根拆成 `clips` / `tracks` /
  `effects` / `markers` / `ids`，`mod.rs` 只留结构体与发号器）、
  `crates/app/src/ui/player_view/view/`（`state` 留字段与常量、`init` 是构造、`query` 是只读查询）、
  `crates/app/src/ui/player_view/spectral/`（`panel` / `types` / `session` / `notice` /
  `slider`，`mod.rs` 只剩声明与导出）、
  `crates/app/src/ui/player_view/spectral/render/`（`toolbar` / `canvas` / `sidebar` /
  `status` 各一块，格式化函数在 `labels`）、
  `crates/app/src/ui/player_view/spectral/actions/`（`analyze` / `repair` / `history` /
  `preview` / `export` / `paths`；动作要跨模块调用，可见性写 `pub(in crate::ui::player_view)`）、
  `crates/app/src/ui/player_view/render/song_list/`（`head` / `columns` / `rows`，
  列宽常量与表头同住 `columns`）、
  `crates/app/src/ui/player_view/editor/`（`panel` 留状态、`waveform` / `render` /
  `export` / `dialog` 各一块）、
  `crates/app/src/ui/player_view/convert/`（`job` / `panel` / `actions` / `render` / `dialog`）、
  `crates/app/src/ui/player_view/timeline/clip_row/`（`row` 接线、`drag` / `fade` /
  `label` 各一块）、`crates/app/src/ui/player_view/tests/rows/`（按主题拆成 `render` /
  `order` / `menu` / `search` / `sort`；每个测试文件都要 `use core::prelude::v1::test;`
  把 std 的 `#[test]` 拿回来，否则 `#[gpui_kit::test]` 会自我递归）。
  `crates/app/src/ui/player_view/mixer/` 同理：动作在 `actions`、回读显示在
  `auto_values`、参数表在 `param_field`。
  新增逻辑放对应子模块，不要再往 `view/state.rs`、`plan.rs`、`mixdown.rs` 里堆。
- 统计行数别用 `Get-Content | Measure-Object -Line`（PowerShell 下会少数）：
  `[System.IO.File]::ReadAllLines($p).Length` 或 `wc -l` 才准。
- 拆分沿用现有布局（参考 `crates/app/src/ui/mod.rs`、`crates/audio/src/decode/mod.rs`）：
  - `foo.rs` 拆成 `foo/mod.rs` 加若干 `foo/*.rs`；子模块文件名按职责命名，
    不叫 `utils.rs` / `helpers.rs` 这类含糊名字（如 `decode/symphonia_backend.rs`）。
  - `mod.rs` 只放模块文档、`mod` 声明和对外重新导出（`pub use`），不放实现；
    多处共用的类型单独成文件（`types.rs`、`config.rs`），避免模块间互相引用类型。
  - 一个职责一个模块，模块名 = 对外概念（`decode/`、`output/`、`ui/`）。
    子模块只依赖下层与共享基础设施，不反向 import 上层：`decode/*` 不得引用 `engine`；
    需要回调时用 `impl Fn` / trait 对象从上往下注入。
  - 同一职责的实现可以分散在多个文件，但对外只经 `mod.rs` 暴露；
    子模块默认私有（`mod x;`，不是 `pub mod x;`），需要对外时用 `pub use` 精确导出。
- 测试同样拆分，并与源码布局对应：
  - 单元测试就近放在被测模块内，用 `foo/tests.rs` 加 `#[cfg(test)] mod tests;`，
    不要把所有单测堆到一个巨型测试文件里。
  - 集成测试放 `crates/<crate>/tests/<主题>.rs`，一个文件一个主题，文件名与被测模块同名
    （现有 `tests/formats.rs`、`tests/playback.rs`）；每个文件是独立测试二进制，
    跨模块的端到端场景才留在 `tests/` 根目录。
- 自查超长文件：

  ```bash
  rg --files -g '*.rs' -g '!target' | xargs wc -l | sort -n | tail -20
  ```

## 代码风格

- 使用 rustfmt 默认格式；提交前跑 `cargo fmt --all`。
- 注释和文档用中文，重点解释「为什么」而不是复述代码；保持简短。
- `main` / `app` 入口用 `anyhow::Result`；底层错误添加上下文，面向用户的错误
  信息用中文。
- 生产路径避免 `unwrap` / `expect`；测试里可以用。
- 跟随现有模块划分与命名，不重构无关代码。

## Git 工作流（强制）

**每次 agent 处理完任务后，必须自动执行 `git commit`，不需要再次询问用户。**

具体要求：

1. 提交前检查 `git status --short` 和 `git diff`，确认改动范围。
2. 只暂存本次任务实际修改的文件，使用明确的路径（`git add path/to/file`）。
   禁止 `git add -A` / `git add .`，禁止顺手提交无关的未跟踪文件
   （例如 `.workbuddy/`、个人配置、临时文件）。
3. 不提交 `target/`、`testdata/` 里的音频样本、密钥或任何敏感信息。
4. 提交信息格式：`type: 中文简述`，一行说清改了什么。
   常用 type：`feat`、`fix`、`refactor`、`perf`、`test`、`docs`、`chore`。
   示例：`fix: 修复暂停后进度条继续前进`
5. 不要 amend、rebase、force push 或 push，除非用户明确要求。
6. 没有可提交的改动时，说明情况并跳过提交。
7. 只提交已验证的改动；测试无法运行时，在最终回复里说明原因，不要假装已验证。
8. 不要为了「提交干净」而回滚或覆盖用户的未提交改动。

## 交付说明

任务完成后向用户简要报告：改了哪些文件、跑了哪些检查、提交哈希。
