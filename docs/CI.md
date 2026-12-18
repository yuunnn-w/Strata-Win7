# CI 与发布

三个 GitHub Actions 工作流：`ci.yml`（每次 push / PR）、`weekly.yml`（每周一）、
`resume.yml`（上游更新之后恢复）。都在 `.github/workflows/` 里。

规则只有一条主线：上游 Strata 一发新版本，自动流程就停下并报错，直到本仓库推上适配过的新版本。
这样不会悄悄发布一个补丁已经错位、或者跟锁定的上游不一致的包。

## 1. ci.yml（每次改动）

| job | 跑在 | 做什么 |
|---|---|---|
| `guard` | ubuntu | 读仓库变量 `WIN7_CI_ENABLED`，为 `false` 时其余 job 全部跳过 |
| `patch-check` | ubuntu | `python tools/patch_doctor.py --check` |
| `test-shell` | ubuntu | `cargo test --locked`（协议、tokenizer、chat、HTTP 端到端） |
| `tokenizer-golden` | ubuntu | 下载 Qwen4 的 tokenizer.json 与 chat template（13 MB，不含权重），生成 fixture GGUF，再跑上游 `qwen4/golden.json` 的 15 组逐 token 对比 |
| `build-shell` | windows-latest | 宿主目标的 `cargo build --release --locked`（只用于网页测试） |
| `build-engine` | self-hosted `windows,cuda114` | `tools/build-engine.ps1`（含 `cuobjdump` 的架构核对），再用 `tools/run-engine.ps1` 跑 `strata-device --list-devices` |
| `build-vision` | self-hosted | `tools/build-vision.ps1` |
| `build-shell-win7` | self-hosted | `tools/build-shell.ps1 -Win7`，紧接着审计 |
| `win7-audit` | self-hosted | 引擎、视觉、Win7 外壳逐个 `tools/win7_audit.py`，findings 必须为 0 |
| `test-web` | ubuntu | `node tools/mdcheck.mjs`（Markdown 规则）、`python tools/i18n_check.py`（中文文案不缺键），再起一个不带引擎的服务跑 `tools/web_smoke.js`（Playwright + chromium） |
| `package` | self-hosted | `tools/package.ps1` 产出 zip 与 `SHA256SUMS` |
| `release` | ubuntu | 只在打了 `v*-win7.*` 的 tag 时运行：创建 release、只保留最近 4 个 |

## 2. weekly.yml（每周一 03:17 UTC）

`guard` → `upstream` → 构建 / 审计 / 网页测试 → `publish`。

`upstream` 这一步是重点：

```bash
python tools/upstream_check.py --lock UPSTREAM.lock --fail-on-drift
```

- 返回 0：lock 与上游最新 tag 一致，继续构建，并按需发布（同一个上游版本已经有 release 就跳过）。
- 返回 2：上游有新 tag，或锁定的 commit 不在远端。这一步失败，`gh variable set WIN7_CI_ENABLED false`
  关掉自动流程，并开一个 issue 说明需要人工 rebase。后面的构建与发布都不跑。

之后的每一周，`guard` 只会打印一条 notice 然后结束，不构建、不发布。

## 3. resume.yml（恢复）

推了新的 `UPSTREAM.lock` + 适配后的补丁到 `main` 就会触发：跑 `upstream_check`（此时应当一致）、
`patch_doctor`、引擎/视觉/外壳构建、Win7 审计，全部通过后 `gh variable set WIN7_CI_ENABLED true`
并创建一个 release。任何一步失败都保持关闭状态，不发布。

这个工作流不受 `guard` 限制，否则关掉以后就再也起不来了。

## 4. 版本与 release

| 名称 | 含义 |
|---|---|
| `VERSION`（本仓库） | 外壳 + 补丁的版本，例如 `0.2.7`；改动语义时递增 |
| `UPSTREAM.lock.product_version` | 上游产品版本，例如 `0.2.34` |
| `UPSTREAM.lock.engine_version` | 上游引擎版本，例如 `0.1.84` |
| release tag | `v<product_version>-win7.<run_number>`，例如 `v0.2.34-win7.1` |
| release 标题 | `Strata 0.2.34 (Win7 / CUDA 11.4 / sm_75+sm_80+sm_86)` |

`/props` 与 `/health` 会同时报出本仓库版本与上游版本，页面上的“关于”也显示，
所以任何一份产物都能追溯到具体上游 commit。

发布内容就是 `tools/package.ps1` 产出的 zip（不含权重）与它的 `SHA256SUMS`。
notes 用 `gh release create --generate-notes`，内容来自两次发布之间的提交记录，
不再单独维护一份 release notes 文档。

## 5. 只保留最近 4 个 release

```bash
gh release list --limit 100 --json tagName,createdAt \
  | jq -r 'sort_by(.createdAt) | reverse | .[4:] | .[].tagName' \
  | xargs -r -n1 gh release delete --yes --cleanup-tag
```

先创建新的再删旧的，避免中间没有可用版本；只删 tag，不动 `main`。

## 6. Runner

| Runner 标签 | 用途 | 需要装什么 |
|---|---|---|
| `self-hosted, windows, cuda114` | 引擎与视觉构建、Win7 审计、打包、真机冒烟 | VS2019 16.11、CUDA 11.4.2、CMake、Ninja、Python、Rust、Node（只用于测试）、一块 RTX 3060 |
| `windows-latest` | 外壳的宿主构建（给网页测试用二进制） | 无 CUDA |
| `ubuntu-latest` | Rust 测试、补丁与上游检查、网页测试 | Python、git、jq、Node |
| `self-hosted, windows, win7`（可选） | Win7 真机冒烟 | Win7 SP1 x64 + 474.11 + sm_86 卡 + Chrome 109 / Firefox 115 |

GitHub 托管的 runner 没有 CUDA 11.4 + VS2019 这套组合，所以引擎构建用自建 runner。
网页测试用的 Node 和 Playwright 只装在 runner 上，发布包本身运行时不需要 Node。

## 7. 权限与变量

| 名称 | 类型 | 用途 |
|---|---|---|
| `WIN7_CI_ENABLED` | repository variable | 熔断开关，只有 `upstream` 失败或人工可以改 |
| `CI_ADMIN_TOKEN` | secret（fine-grained PAT） | 写 Actions variables、开 issue、发布 release |
| `GITHUB_TOKEN` | 自动 | 检出、上传 artifact |

`pull_request` 不使用 `CI_ADMIN_TOKEN`；fork 的 PR 不会跑 self-hosted runner。
日志里不打印 PAT。第三方二进制只从 `assets/win7/assets.lock` 里固定了 SHA256 的 URL 取。

## 8. 缓存

- Rust：用 `Swatinem/rust-cache`，key 含 `Cargo.lock` 的哈希与目标三元组。
- 引擎：缓存 CMake/Ninja 产物目录，key 含 `UPSTREAM.lock`、`patches/**` 的哈希、CUDA 与 MSVC 版本。
- 不缓存 `vendor/strata` 打完补丁的状态：每次都从锁定的 commit 重新检出再打补丁，保证可复现。

## 9. 失败时

| 失败 | 行为 |
|---|---|
| 补丁不能干净重放 | 构建失败，不发布；不改 `WIN7_CI_ENABLED`（周更的上游漂移除外） |
| 上游有新 tag | 周更失败，开关置 `false`，开 issue |
| 引擎或视觉构建失败 | 失败，保留日志 artifact，不发布 |
| Win7 审计有问题 | 失败，不发布，输出新增的 API |
| 测试失败 | 失败，不发布 |
| 发布失败 | 不删除旧 release |
