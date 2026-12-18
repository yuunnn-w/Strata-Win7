# 文档

| 文档 | 给谁看 | 内容 |
|---|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | 改代码的人 | 进程划分、请求路径、代码结构、发布目录 |
| [API.md](API.md) | 接接口的人 | OpenAI 接口、管理与监控端点、引擎行协议、调参工具接口 |
| [CONFIG.md](CONFIG.md) | 配置服务的人 | 配置文件、引擎参数的透传与审计、请求级参数 |
| [MODEL.md](MODEL.md) | 选权重的人 | 支持的模型与格式、离线转换、量化选型、显存预算 |
| [BUILD.md](BUILD.md) | 自己构建的人 | 工具链版本、构建命令、验证、常见问题 |
| [PATCHING.md](PATCHING.md) | 维护补丁的人 | 补丁的写法和规则、跟着上游更新的流程 |
| [WIN7.md](WIN7.md) | 排查系统问题的人 | CRT、API 回退、Rust 目标、审计方法与未验证项 |
| [CI.md](CI.md) | 管发布的人 | 三个工作流、上游漂移熔断、版本号与发布保留 |
| [AGENT_GUIDE.md](AGENT_GUIDE.md) | 部署与调参（含 Agent） | 交付包目录、全部配置项含义、四档配置、调参方法 |

随发布包一起分发的还有 `MODEL.txt`（权重来源与校验和）和 `WIN7-README.txt`（现场快速上手）。
