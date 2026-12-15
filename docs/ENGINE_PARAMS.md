# 引擎参数暴露指南

本文说明 `strata-server.exe` 如何把上游 `strata-engine.exe` 的参数完整地交给用户。

## 1. 原则

1. **不吞参数**：引擎支持的参数，Rust 侧至少能通过透传到达；类型化只是便利。
2. **不复制默认值**：用户没给的值不传，让引擎用自己的默认值；避免 Rust 侧默认值过期。
3. **可审计**：启动日志和 `--print-effective-args` 显示最终 argv（密钥/长值脱敏）。
4. **可向前兼容**：上游新增 flag 不需要改 Rust 代码，透传立即可用。

## 2. 三层入口

### 2.1 类型化常用参数

约 50 个，带类型/范围/帮助，覆盖日常使用：

```text
--model-dir --pack --native --native-dense-gguf --ple-gguf --expert-profile
--ctx/--max-context --prefill --kv --kv-resident --kv-grow
--expert-cache --expert-cache-per-layer --vram-reserve-mib --ram-keep-gib
--spec --mtp --mtp-draft-vocab --draft --draft-model --draft-tap --draft-conf
--gpu --layer-split --pipeline-windows --peer-device
--host --port --api-key-env --parallel/--batch --batch-groups
--log-file --verbose
```

### 2.2 全量透传

```text
--engine-arg <ARG>        可重复
--engine-args "<STRING>"  原样追加
--engine-env KEY=VALUE    可重复
--engine-env-file <FILE>  每行 KEY=VALUE
```

示例：

```powershell
strata-server.exe --model-dir D:\models\qwen4 `
  --engine-arg --no-prefill-borrow `
  --engine-arg --expert-cache --engine-arg 12000 `
  --engine-arg --lookup-chain --engine-arg 4 `
  --engine-env STRATA_SPEC_COST=1
```

### 2.3 配置文件

```toml
[engine]
pack = "pack"
native = "qwen4-35b-a3b-trunk40.gguf"
ple_gguf = "Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf"
expert_profile = "expert-profile.bin"
expert_cache = "auto"
prefill = 4096
max_context = 32768
kv = "int8"
spec = 2
vram_reserve_mib = 512

# 任意 flag：snake_case 或原样 key
no_prefill_borrow = true
lookup_chain = 4

# 特殊/新参数原样追加
extra_args = ["--batch", "1"]

[engine.env]
STRATA_SPEC_COST = "1"
```

数组 → 重复 flag；`true` → 只加 flag；`false` → 不加。

优先级：**CLI > 环境变量 > strata.toml > 引擎默认**。

`strata-server.exe` 默认读取 `strata.toml`：

1. `--config <path>`；
2. 当前工作目录的 `strata.toml`；
3. exe 同目录的 `strata.toml`；
4. 都没有则只用 CLI/默认。

项目根目录已提供 `strata.toml`；发布包也会带上它。`--no-config` 可跳过。

## 3. 参数分类（按上游 175 个 flag）

### 3.1 模型 / 权重

```text
--pack --native --native-dense-gguf --ple-gguf --no-ple
--expert-profile --expert-profile-save --expert-profile-save-every
--embd-gguf --native-head-gguf --keep-canonical
```

### 3.2 上下文 / KV / prompt 缓存

```text
--max-context --prefill --kv --kv-resident --kv-grow
--prompt-cache --prompt-cache-every --prompt-cache-tail --prompt-cache-spread
--conversation-cache-mib --conversation-cache-slots
--conversation-cache-min-free-mib --conversation-cache-min-tokens
--conversation-cache-park-gain --conversation-cache-rewind-keep
--conversation-cache-swap-block-mib
--session-min-free-mib --session-save-reclaim
--turn-token --tail-role-token
```

### 3.3 显存 / 专家缓存 / 内存

```text
--expert-cache --expert-cache-per-layer
--expert-cache-device1 --expert-cache-device2 --expert-cache-device3
--expert-cache-cpu-order --expert-cache-remote-placement
--vram-reserve-mib --vram-reserve-later-mib
--vram-elastic --vram-segment-mib
--ram-keep-gib --memory-limit-mib
--resident-experts --resident-cpu-experts
--shared-expert-arena --shared-late
--native-bf16 --native-bf16-extra
```

### 3.4 草稿 / 投机解码

```text
--spec --spec-min-p --spec-follow --spec-cost (env)
--mtp --mtp-draft-vocab --mtp-max-t --mtp-q4 --mtp-hnorm
--draft --draft-model --draft-tap --draft-conf --draft-fallback
--draft-cap --draft-rule --draft-mtp-min-p --draft-mtp-spec
--lookup-chain --lookup-chain-min --lookup-max-t --lookup-sizes
--suffix-draft --coupled-draft --no-coupled-draft
```

### 3.5 多 GPU / 分层

```text
--gpu --layer-split --gpu-stages --gpu-only-full
--pipeline-windows --peer-device --peer-reserve-mib --peer-slots
--peer-prefill-rows --peer-adapt-swaps
--trim-stage-weights --no-trim-stage-weights
--sync-every-layer --stage-timing
```

### 3.6 批处理 / 服务

```text
--serve --batch/--parallel/--slots --batch-groups
--batch-mtp --batch-decode-share (env) --piped-concurrent (env)
--adapt-async --adapt-every --adapt-min-gain --adapt-swaps
--pcie-frac --short-read --no-hit-poke
```

### 3.7 采样 / RoPE / 控制

```text
--temperature --top-k --top-p --greedy --seed
--rope-freq-base --rope-freq-scale --rope-scale --rope-scaling
--yarn-attn-factor --yarn-beta-fast --yarn-beta-slow
--yarn-ext-factor --yarn-orig-ctx
--control-vector --control-vector-layer-range --control-vector-scaled
--cvec-mode --cvec-dir
--loop-adapter --loop-passes --loop-coda --loop-cd-*
```

### 3.8 CPU / 调试 / 统计

```text
--pool-workers --pool-cores --pool-tasks --pool-affinity
--aux-cpus --host-core --no-pool --no-host-worker
--stats --stage-timing --calibrate --check-logits
--dump-logits --dump-layers --dump-halves --dump-mixed --dump-residual
--dump-routing --window-hashes --graph-only --no-capture --no-token-graph
--memory-limit-mib
```

### 3.9 视觉

引擎侧：

```text
--vision
--vision-reserve-mib   (如提供)
```

视觉编码器 `strata-vision` 独立进程：

```text
--mmproj <mmproj-BF16.gguf>
--model <text.gguf>    (兼容旧参数，可省略)
--gpu
--threads N
--max-tokens N
--min-tokens N
```

Rust 侧在 `strata-model.json` 的 `vision` 段配置；`strata-server` 启动/重启视觉编码器。

### 3.10 其它

```text
--vision
--native-flash-attn-short --native-gdn --native-qsa --native-router ...
--no-fused-gr --gr-fp32-activations --gr-native-mmvf
```

> 完整列表以 `strata-engine.exe --help` 为准；下面的分类覆盖上游 v0.2.31（engine 0.1.80）help 里的 176 个长选项。

## 4. 参数可达性与核对

**没有“参数注册表”文件**：引擎的每一个 flag 都可达，靠的是 §2 的三层入口——类型化字段（编译期检查）、
`[engine]` 表（键名转 `--kebab-case`，任意上游 flag 直接可用）、`extra_args` / `--engine-arg`（原样追加）。

核对手段（都是本服务器已有的命令）：

```text
strata-server.exe --print-effective-args   # 打印最终传给引擎的 argv（路径已按配置目录解析），然后退出
strata-server.exe --dry-run                # 同上，并列出使用的配置文件与关键路径
strata-engine.exe --help                   # 上游当前的完整 flag 列表
```

上游换版本时的差异由 §1 的补丁/参数流程处理：`tools/upstream_check.py` 比对 `UPSTREAM.lock` 与上游
release，漂移就让 CI 失败；类型化字段如果被上游删掉，`[engine]` 同名键仍会透传，但 Rust 映射需要更新。

## 5. 请求级参数

由 Rust 映射到 `GEN`/`BGEN` 行的请求字段：`temperature`、`top_p`、`top_k`、`min_p`、`seed`、
`max_tokens`、`stop`、`presence/frequency_penalty`、`repeat_penalty`、`penalty_last_n`，
以及 `reasoning_effort`（思考档位）、`tools`/`tool_calls`。

按请求可切换但**当前外壳未接**的引擎能力：

| 引擎 | 说明 |
|---|---|
| `cvec=0|1` | 控制向量（实验性速度投影）按请求开关；见 §7 |
| `logprobs` | 引擎有 `LP` 行，本外壳未接；请求里出现会得到 400 |
| `hold` / `holdb` | 引擎协议支持的多轮保持；本外壳用会话缓存代替 |

其余引擎参数在启动时固定，`--parallel` 时所有槽共用同一组参数。

## 6. 示例：A4000 16 GB

推荐用配置文件而不是长命令行：[`profiles/strata-16g.toml`](../profiles/strata-16g.toml) 已按 16 GB 调好，
交付包根目录的 `strata.toml` 是同一份内容（路径相对各自目录解析）。

```powershell
strata-server.exe --config profiles\strata-16g.toml
```

临时覆盖个别引擎参数（会追加在配置文件之后）：

```powershell
strata-server.exe --config profiles\strata-16g.toml `
  --engine-arg --expert-cache --engine-arg auto `
  --engine-arg --kv --engine-arg int8 `
  --engine-env STRATA_SPEC_COST=1
```

用 `--print-effective-args` 打印最终传给引擎的参数顺序，确认每一项都到达了引擎。
Qwen4 没有 MTP 运行时：不要配 `--mtp`，需要投机解码时用 `draft = "dflash2"`（见
[QWEN4_SUPPORT.md](QWEN4_SUPPORT.md)）。

## 7. 控制向量（实验性速度投影）

引擎支持 llama.cpp 的 control-vector 格式，q4_lite/Qwen4 几何同样支持：

```toml
[engine]
control_vector_scaled = "qwen4-35b-cvec.gguf:1.0"   # 路径键，相对配置文件目录解析
control_vector_layer_range = [8, 33]
cvec_mode = "project"                                # add | project
cvec_dir = "per-layer"                               # per-layer | single:L
```

启动日志会打印 `control vector mode = project, dir = per-layer, layers 8..33 (N steered)`，
并把摘要放进 `INFO cvec=…`。加载器的校验（`engine/src/program/generate.cpp` 的
`load_control_vectors`）：文件必须是 `general.architecture = controlvector`；每条
`direction.<层>` 必须是 `n_embd` 个 f32（Qwen4 为 2,048）；超出模型层数的方向被忽略；
`controlvector.model_hint` 与当前模型不符会打印警告。

向量文件从哪来：

- 上游自带 `terminal/data/experimental-speed-projection/`，只针对 **Qwen3.8-Flash-Next**
  （2,560 维 / 47 层），**不能用于 Qwen4**（2,048 维 / 40 层）。
- Qwen4-35B-A3B 的向量由社区提供，例如 `cxfcxf/qwen4-35b-cvec`（Apache-2.0，
  2,048 维 / 层 8–33，专为 Strata 的 project 模式制作）。本项目不预置该文件；
  需要时自行下载、核对 sha256，并按上面的参数配置。

**当前外壳的状态**：参数透传可用（如上），但请求级 `cvec=0|1` 与 `experimental_speed_projection`
字段尚未接入，`/metrics` 也不报告 `cvec`，因此网页里的“实验性速度投影”开关不会显示。
要按请求切换或观测，需要实现这三项。

## 8. 调参 Agent（工具化改配置）

引擎参数可以由网页里的调参 Agent 或本机程序通过 `/api/agent/*` 修改：白名单校验、
保留注释的 TOML 行级补丁、重启健康门（READY + 1-token 冒烟）、失败自动回退、
`run_benchmark` 真实测速对比。端点契约与 `[agent]` 配置段见 [API.md](API.md) 第 7 节；
网页里的开关（聊天设置 → Agent 调参，默认关）只控制 tools 与基础提示词的注入。
