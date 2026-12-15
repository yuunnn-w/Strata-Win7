# CI/CD 设计

## 1. 目标

- 每次 push/PR：验证补丁、构建、测试、Win7 审计。
- 每周：检查上游 Strata 是否有新版本；没有则构建/审计/按需发布；有则**立即失败并熔断**，等待人工更新。
- 上游变化后，自动流程不再运行，直到维护者推送新的适配版本。
- 发布带 Strata 版本号的可执行程序；最多保留 4 个 release。

## 2. 工作流

| 文件 | 触发 | 作用 |
|---|---|---|
| `.github/workflows/ci.yml` | push / PR / workflow_dispatch | 补丁检查、构建、测试（含网页）、审计、打包 |
| `.github/workflows/weekly.yml` | `schedule`（每周一 03:17 UTC） | 上游漂移检查、构建/审计/网页测试/按需发布、熔断 |
| `.github/workflows/resume.yml` | push 到 `main` / workflow_dispatch | 验证新 lock + 补丁，成功后恢复周更 |
| `.github/workflows/release.yml` | workflow_call | 创建 release、上传资产、保留最近 4 个 |

所有工作流第一个 job 都是 `guard`：

```yaml
guard:
  runs-on: ubuntu-latest
  outputs:
    enabled: ${{ steps.check.outputs.enabled }}
  steps:
    - id: check
      run: |
        if [ "${{ vars.WIN7_CI_ENABLED }}" = "false" ]; then
          echo "enabled=false" >> "$GITHUB_OUTPUT"
          echo "::notice::Win7 CI is disabled (upstream drift or manual hold)."
        else
          echo "enabled=true" >> "$GITHUB_OUTPUT"
        fi
```

后续 job：

```yaml
build:
  needs: guard
  if: needs.guard.outputs.enabled == 'true'
```

`resume.yml` 例外：它在 `WIN7_CI_ENABLED=false` 时也要运行，用于恢复。

## 3. 上游漂移与熔断

### 3.1 检查

`tools/upstream_check.py`：

1. 读取 `UPSTREAM.lock`（`repo`、`ref`、`commit`）。
2. `git ls-remote --tags --heads <repo>`。
3. 找到最新 `v*` 语义版本 tag；比较 `ref` 和 `commit`。
4. 输出：
   - `same`：lock 与远端一致；
   - `drift`：远端有更新的 tag，或 lock 的 commit 不在远端。
5. `--fail-on-drift`：drift 时退出码 2。

### 3.2 周更流程

```yaml
name: weekly
on:
  schedule:
    - cron: '17 3 * * 1'
  workflow_dispatch:

jobs:
  guard: ...
  upstream:
    needs: guard
    if: needs.guard.outputs.enabled == 'true'
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: python tools/upstream_check.py --lock UPSTREAM.lock --fail-on-drift
      - name: Disable CI on drift
        if: failure()
        env:
          GH_TOKEN: ${{ secrets.CI_ADMIN_TOKEN }}
        run: |
          gh variable set WIN7_CI_ENABLED --body false
          gh issue create --title "[CI] Upstream Strata changed; Win7 patches need rebase" \
            --body "UPSTREAM.lock no longer matches the latest upstream tag. CI is disabled until a local update is pushed."
  build:
    needs: [guard, upstream]
    if: needs.guard.outputs.enabled == 'true' && needs.upstream.result == 'success'
    ...
```

注意：`if: failure()` 的步骤在 `upstream` job 失败后执行；`build` 不会运行。`gh variable set` 需要 `CI_ADMIN_TOKEN`。

### 3.3 熔断后的行为

- `WIN7_CI_ENABLED=false` 后，`ci.yml`、`weekly.yml` 的 `build`/`release` 全部跳过。
- 周更仍会触发 guard，但只打印 notice 并退出，不构建、不发布。
- 要恢复，必须由维护者推送新版本（更新 lock/补丁），触发 `resume.yml`。

### 3.4 恢复流程

```yaml
name: resume
on:
  push:
    branches: [main]
  workflow_dispatch:

jobs:
  validate:
    runs-on: [self-hosted, windows, cuda114]
    steps:
      - uses: actions/checkout@v4
      - run: python tools/upstream_check.py --lock UPSTREAM.lock
      - run: python tools/patch_doctor.py --check
      - run: ./tools/build-engine.ps1 -Configuration Release
      - run: ./tools/build-shell.ps1
      - run: python tools/win7_audit.py --build dist
      - name: Re-enable CI and publish
        env:
          GH_TOKEN: ${{ secrets.CI_ADMIN_TOKEN }}
        run: |
          gh variable set WIN7_CI_ENABLED --body true
          ./tools/package.ps1 -Out dist
          gh release create "v$(Get-Content VERSION)-win7.${{ github.run_number }}" ...
```

恢复条件：

- `UPSTREAM.lock` 与远端一致；
- 补丁全部 apply；
- 引擎构建/链接成功；
- Win7 审计通过；
- 外壳测试通过。

任何一步失败：保持 `false`，不发布。

## 4. 版本与发布

### 4.1 版本号

- `UPSTREAM.lock.product_version`：上游产品版本（例如 `0.2.31`）。
- `UPSTREAM.lock.engine_version`：引擎版本（例如 `0.1.80`）。
- 本项目 `VERSION`：外壳与补丁的版本号。
- Release tag：`v<product_version>-win7.<build>`，例如 `v0.2.31-win7.1`。
- Release title：`Strata 0.2.31 (Win7 / CUDA 11.4 / sm_75+sm_80+sm_86) build 1`。

### 4.2 发布内容

`tools/package.ps1` 组装的目录就是交付目录的结构（权重除外）：

```text
strata-win7-<version>-x64/
├─ strata-server.exe
├─ strata-engine.exe
├─ strata-vision.exe
├─ strata-device.exe
├─ cudart64_110.dll
├─ cublas64_11.dll
├─ cublasLt64_11.dll
├─ web/                       # 对话页 / 监控页 / 独立监控页（离线、默认中文）
├─ profiles/strata-*.toml     # 6 / 8 / 12 / 16 GB 四档
├─ strata.toml                # 默认 16 GB 配置（路径相对自身）
├─ start.bat, start-{6g,8g,12g,16g}.bat
├─ MODEL.txt                  # 权重来源、sha256、获取方式（ModelScope 直连）
├─ WIN7-README.txt
├─ LICENSE / NOTICE / VERSION
└─ SHA256SUMS                 # 包内全部文件（递归），不含清单自身
```

模型权重与 `mmproj-BF16.gguf` 不随程序包分发，按 `MODEL.txt` 取。
传 `-MetadataDir <模型目录>` 时会附带由权重派生、但不是模型本体的小文件
（`expert-profile.bin`、`draft_vocab.bin`）；不传则包仍可用，只是需要用户自己生成或下载。

每个 release 的 notes 包含：

- 上游 commit/tag、engine 版本；
- CUDA/MSVC/Rust 版本；
- 补丁列表摘要；
- 验证结果（构建、设备、协议 golden、API/网页测试、审计、冒烟）；
- SHA256；
- 网页版本/UPSTREAM commit。

### 4.3 保留策略

最多保留 4 个 release。发布后执行：

```bash
gh release list --limit 100 --json tagName,createdAt \
  | jq -r 'sort_by(.createdAt) | reverse | .[4:] | .[].tagName' \
  | xargs -r -n1 gh release delete --yes --cleanup-tag
```

注意：

- 只删除 release 的 tag，不删除 `main` 分支。
- 先创建新 release，再清理旧 release，避免中间状态没有可用版本。
- 如果 `gh release list` 返回不足 4 个，跳过。

## 5. Runner 设计

| Runner | 用途 | 要求 |
|---|---|---|
| `self-hosted, windows, cuda114` | 引擎/视觉构建、Win7 审计、打包、真实 GPU 冒烟、Playwright | VS2019 16.11、CUDA 11.4.2、RTX 3060、CMake、Ninja、Python、Rust、Node（仅测试） |
| `windows-latest` | Rust 单元测试、clippy、格式检查、Playwright | 无需 CUDA/GPU |
| `ubuntu-latest` | patch doctor、upstream check | Python、git、jq |
| `self-hosted, windows, win7`（可选） | Win7 真机冒烟 | Win7 SP1 x64 + 474.11 + RTX 3060 + Chrome 109/Firefox 115 |

GitHub 托管 runner 没有 CUDA 11.4 + VS2019 组合；如需全托管，可安装 CUDA 11.4 + VS2019 Build Tools，但构建时间和稳定性较差。推荐 self-hosted。网页测试的 Node 只装在 runner 上，不进入发布包。

## 6. 权限与 secret

| 名称 | 类型 | 权限/用途 |
|---|---|---|
| `WIN7_CI_ENABLED` | Repository variable | `true`/`false`；熔断开关 |
| `CI_ADMIN_TOKEN` | Secret（fine-grained PAT） | Actions variables 写、Contents 写、Issues 写、Releases 写 |
| `GITHUB_TOKEN` | 自动 | 检出、上传 artifact、创建 release（按需） |

不要在日志中打印 PAT。`gh variable set` 只在 drift/恢复步骤使用。

### 6.1 审计基线

三个二进制（引擎、视觉、外壳）的导入审计必须归零；`tools/win7_known_gaps.txt` 为空，CI 不传 `--allow-known-gaps`。新增导入会直接失败。

## 7. 构建缓存

- Rust：`Swatinem/rust-cache`，key 包含 `Cargo.lock` 哈希和 target。
- CUDA/引擎：缓存 `build/engine` 的 CMake/Ninja 产物；key 包含 `UPSTREAM.lock`、`patches/**` 哈希、CUDA/MSVC 版本。
- 不要缓存 `vendor/strata` 的修改后状态；每次从 lock 重新 clone/checkout，保证可复现。

### 7.1 测试矩阵

| 层 | 测试 | Runner | 失败处理 |
|---|---|---|---|
| 补丁 | `patch_doctor.py`、干净 clone `git apply --check` | ubuntu | 失败，不发布 |
| 引擎 | `strata --help`、`strata-device --list-devices` | self-hosted cuda114 | 失败，不发布 |
| 协议 | mock engine fixture：`GEN` 逗号 id、位置参数 `DONE`、`LP`/`PP`/`RESUME` | windows | 失败，不发布 |
| Tokenizer | 上游 `qwen4/golden.json` 15 组逐 token | windows | 失败，不发布 |
| API | OpenAI Python SDK：流式/非流式/tools/stop/取消；SSE 帧断言 | windows | 失败，不发布 |
| 视觉 | `strata-vision --help`、`READY`、`ENC` 四象限图 | self-hosted cuda114 | 失败，不发布 |
| 网页 | `tools/mdcheck.mjs`（Markdown 块与内联规则、HTML 转义、流式半截代码块）；Playwright 冒烟：对话页默认中文与 `?lang=en`、`/monitor.html` 渲染、控制台无错误 | ubuntu（Node 仅测试） | 失败，不发布 |
| Win7 | 真机启动、文本、视觉、`/`、`/monitor` | self-hosted win7（可选） | 警告/失败按阶段 |

网页测试的 Node/Playwright 只是 CI 工具，不进入发布包，也不改变“运行时无 Node 依赖”。

## 8. 失败处理

| 失败 | 行为 |
|---|---|
| 补丁 apply 失败 | CI 失败；不发布；不改变 `WIN7_CI_ENABLED`（除非是周更上游漂移） |
| 上游漂移 | 周更失败；设置 `false`；创建 issue |
| 构建失败 | CI 失败；保留日志 artifact；不发布 |
| Win7 审计失败 | CI 失败；不发布；输出缺失 API 列表 |
| 测试失败 | CI 失败；不发布 |
| 发布失败 | 不清理旧 release；重试或手动发布 |

## 9. 安全

- `pull_request` 不使用 `CI_ADMIN_TOKEN`；只在 `push`/`schedule`/`workflow_dispatch` 使用。
- 来自 fork 的 PR 不执行 self-hosted runner（GitHub 默认限制）；如需要，使用 `pull_request_target` 时要严格审查。
- 发布产物生成 SHA256；可选 Authenticode 签名。
- 不在 CI 中下载未固定版本的第三方二进制；`assets.lock` 记录 SHA256。
