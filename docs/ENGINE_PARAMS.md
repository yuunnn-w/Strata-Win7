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

> 完整列表以 `strata-server --list-engine-params` 或内嵌引擎 `--help` 为准；本文只列分类和代表项。

## 4. 参数注册表

构建时由 `tools/engine_params.py` 解析 `strata --help`，生成 `engine_params.json`：

```json
{
  "engine": "strata",
  "version": "0.1.77",
  "flags": [
    {"name": "--max-context", "takes_value": true, "default": "8192", "category": "context", "typed_in_shell": true}
  ]
}
```

命令：

```text
strata-server --list-engine-params
strata-server --list-engine-params --json
strata-server --print-engine-help
strata-server --print-effective-args
strata-server --dry-run
```

CI：
- 上游新增 flag 未分类 → warning（透传仍可用）；
- 类型化 flag 被上游删除 → 失败，需要更新 Rust 映射；
- `--print-effective-args` 的 golden test 保证参数不丢失。

## 5. 请求级参数

OpenAI 请求里的 `temperature`、`top_p`、`top_k`、`seed`、`max_tokens`、`stop` 由 Rust 映射到 `GEN` 行；其余引擎级参数在启动时固定，不能按请求改变（除非引擎协议支持）。`--parallel` 时每个请求仍用同一组引擎参数。

## 6. 示例：A4000 16GB 的常用组合

```powershell
strata-server.exe --model-dir D:\models\qwen4 `
  --engine-arg --expert-cache --engine-arg auto `
  --engine-arg --ple-io --engine-arg ram `
  --engine-arg --kv --engine-arg int8 `
  --engine-arg --spec --engine-arg 2 `
  --engine-arg --mtp --engine-arg D:\models\qwen4\mtp\rt `
  --engine-arg --no-prefill-borrow `
  --engine-env STRATA_SPEC_COST=1 `
  --host 127.0.0.1 --port 8080
```

`--print-effective-args` 应显示这些参数按序到达引擎。
