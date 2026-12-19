# Win7 二进制资产

本目录存放 Win7 兼容所需的预编译库。二进制体积较大，不提交到 git；
运行 `tools/fetch-assets.ps1`（本地可加 `-Proxy http://127.0.0.1:7890`）会按 `assets.lock` 下载、校验 SHA256 并解压到位，CI 和构建脚本都靠它。

## 需要的文件

```text
assets/win7/vc-ltl/x64/
├─ libucrt.lib
├─ libvcruntime.lib
├─ ucrt.lib
└─ vcruntime.lib

assets/win7/yy-thunks/
├─ YY_Thunks_for_Win7.obj
├─ YY.Depends.Analyzer.exe   # 仅开发/CI，不随发布包
└─ Config/                   # Analyzer 的 6.1.7600.txt 等，来自 YY-Thunks-Lib.zip
```

## 版本

以发布时的最新稳定版为准；当前参考：

- VC-LTL5 v5.3.1（`VC-LTL-Binary.7z`）
- YY-Thunks v1.2.3（`YY-Thunks-Objs.zip`、`YY-Thunks-Lib.zip`）

实际版本、下载 URL、SHA256 写入 `assets.lock`。CI 和构建脚本只认 `assets.lock`。

## 许可证

VC-LTL5 与 YY-Thunks 均为 MIT。保留其版权与许可证文本，见根目录 `NOTICE`。
