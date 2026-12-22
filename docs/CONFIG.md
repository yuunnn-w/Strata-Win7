# 配置与参数

## 1. 配置文件

服务器按这个顺序找配置文件：

1. `--config <路径>`；
2. 当前工作目录的 `strata.toml`；
3. 可执行文件同目录的 `strata.toml`；
4. 都没有就只用命令行和默认值（`--no-config` 强制跳过）。

文件是 TOML，四节：`[server]`、`[model]`、`[engine]`、`[vision]`，调参工具另有 `[agent]`。
所有相对路径都相对配置文件所在目录解析，所以整个目录可以整体搬走。
仓库根目录的 `strata.toml` 是带注释的示例；发布包根目录的 `strata.toml` 是 16 GB 档的实际配置，
内容与 `profiles/strata-16g.toml` 相同（只是路径不带 `../`）。

生效顺序：命令行 > 环境变量 > 配置文件 > 引擎默认值。

每个配置项的含义和四档取值的对照表在 [AGENT_GUIDE.md](AGENT_GUIDE.md) 第 2 节，那里也是交付包里
给部署人员（或调参 Agent）读的手册。

## 2. 让参数到达引擎

三条路，都在 `strata-server.exe` 里实现：

1. `[engine]` 表里直接写键名。键名里的 `_` 会换成 `-`，所以 `max_context = 262144` 变成
   `--max-context 262144`；值为 `true` 只加开关不带参数，`false` 整个省略；数组用逗号连成一个值（引擎的列表参数就是这个格式）。
2. `extra_args = ["--lookup-chain", "4"]`：原样追加，用于上游新加的参数。
3. 命令行 `--engine-arg <ARG>`（可重复）和 `--engine-env KEY=VALUE`（可重复）：
   直接给引擎加参数和环境变量，不改配置文件。

服务器的命令行只有这些：

```text
--config <PATH>            指定配置文件
--no-config                不读配置文件
--host / --port            监听地址
--model-name / --model-dir 模型名与目录
--tokenizer <PATH>         提供 tokenizer 元数据的 GGUF
--engine <PATH>            引擎程序路径
--web-dir <PATH>           网页目录
--ctx / --parallel         上下文与并发槽
--api-key                  非回环监听时必须设置
--engine-arg / --engine-env  透传给引擎的参数与环境变量
--allow-no-tokenizer       没有 tokenizer 也启动（只用于测试用的假引擎）
--engine-no-serve          不给引擎加 --serve（测试脚本用）
--print-effective-args     打印最终传给引擎的 argv 后退出
--dry-run                  打印解析后的配置与关键路径后退出
```

引擎参数不做白名单：上游 `strata` 的每一个长选项都能通过上面三条路到达引擎，
完整列表以 `strata-engine.exe --help` 为准。服务器不复制引擎的默认值——没写的参数就不传，
这样上游改默认值时不会在 Rust 侧留下旧值。

例如上游 v0.2.37 新加的 `--cpu-experts`（CPU 参与漏专家计算：`auto` / `0` / 线程数）和
`--conversation-spill-idle-s`（会话落盘的空闲写出秒数）在配置文件里直接写 `cpu_experts = "auto"` 和
`conversation_spill_idle_s = 30` 即可，不用等外壳加白名单。
引擎对不认识的 flag 会直接退出，所以升级上游后要改的是映射，不是透传机制。
`[engine.env]` 里的 `STRATA_*` 变量同理，原样进入引擎进程的环境。

## 3. 检查最终参数

```powershell
strata-server.exe --config profiles\strata-12g.toml --print-effective-args
```

输出就是启动引擎时的 argv（路径已解析），可以直接和 `--help` 对照。
`/props` 的 `engine_args` 字段和服务器启动日志也报同一份参数数量。

## 4. 请求级参数

这些字段由服务器映射到 `GEN` / `BGEN` 行：`temperature`、`top_p`、`top_k`、`min_p`、`seed`、
`max_tokens`、`stop`、`presence_penalty`、`frequency_penalty`、`repetition_penalty`、`penalty_last_n`，
以及 `reasoning_effort`（思考档位）和 `tools` / `tool_calls`。请求字段的完整语义在 [API.md](API.md)。

引擎支持、但当前外壳没有接的按请求能力：

| 引擎侧 | 状态 |
|---|---|
| `cvec=0|1`（控制向量按请求开关） | 未接；固定启用可以用 `[engine]` 参数配，见下一节 |
| `LP` 行的 logprobs | 未接；请求里带 `logprobs` 会得到 400 |
| `hold` / `holdb`（多轮保持） | 未接；多轮复用由引擎的会话缓存承担 |

其余引擎参数在启动时固定，`parallel > 1` 时所有槽共用同一组参数。

## 5. 控制向量（实验性速度投影）

引擎支持 llama.cpp 的 control-vector 文件，Qwen4 几何也一样，参数可以直接写进 `[engine]`：

```toml
[engine]
control_vector_scaled = "qwen4-35b-cvec.gguf:1.0"
control_vector_layer_range = [8, 33]
cvec_mode = "project"          # add | project
cvec_dir = "per-layer"         # per-layer | single:L
```

启动日志会打印 `control vector mode = …`，并把摘要放进 `INFO cvec=…`。
文件格式要求由上游校验：`general.architecture = controlvector`，每条 `direction.<层>` 是 `n_embd` 个 f32
（Qwen4 是 2,048 个），超出模型层数的方向被忽略。

上游自带的向量只针对 Qwen3.8-Flash-Next（2,560 维、47 层），不能用在 Qwen4 上；
Qwen4 的向量由社区提供（例如 `cxfcxf/qwen4-35b-cvec`，Apache-2.0，2,048 维、层 8–33）。
本项目不预置该文件，也不在请求级或 `/metrics` 里报告 `cvec`，因此网页上的“实验性速度投影”开关不显示。

## 6. 用调参工具改配置

`/api/agent/*` 可以在不重启服务的情况下改白名单里的参数并重启引擎，失败自动回退。
可改的键是白名单里的 73 项（`[engine]` 性能/显存/缓存参数、`[vision]` 参数，以及 10 个字符串值的 `env.STRATA_*`），其余一律拒绝。
端点契约见 [API.md](API.md) 第 7 节，实际用法见 [AGENT_GUIDE.md](AGENT_GUIDE.md) 第 6 节。
