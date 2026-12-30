# 补丁系列

## 顺序

`series` 中的顺序就是应用顺序：

```text
0001-cuda11-api-compat.patch
0002-cxx17-compat.patch
0003-gdn-movmatrix-fallback.patch
0004-dflash2-enable.patch
0005-win7-cpu-sets.patch
0007-unbuffered-engine-stderr.patch
```

## 规则

- 每个补丁只解决一类问题；不混入格式化/重命名。
- 补丁必须带版本保护，不能破坏 CUDA 12/13 构建。
- 新文件先 `git add -N` 再 `git diff`，确保补丁包含完整文件。
- 上游修复后删除补丁，并在下表记录。

## 状态

| 补丁 | 主题 | 状态 | 备注 |
|---|---|---|---|
| 0001 | CUDA 12 API → 11.4 | 已验证 | 兼容头重载 shim（graph instantiate / driver entry point）+ PDL/graph/cluster 守卫；调用点不再逐处改写 |
| 0002 | C++20 → C++17 | 已验证 | 模板 lambda、constexpr、range-for lambda |
| 0003 | `movmatrix` 回退 | 已验证编译 | 运行时数值一致性待测 |
| 0004 | DFlash2 编译修复 | 已验证编译 | 静态 lambda → 辅助函数；可选禁用 |
| 0005 | Win7 CPU Sets 回退 | 已验证（真机 Win7 反馈后加固） | 动态加载 Win10 API，并探测返回 `ERROR_NOT_SUPPORTED` 的桩；Win7 用可逆 group affinity，CPU Sets 被拒时也回退它；`STRATA_WIN7_CPU_AFFINITY=0` 关闭 |
| 0007 | 引擎 stderr 无缓冲 | 已验证 | MSVC 在 stderr 是管道时块缓冲，服务器读不到实时的 park/失败日志；与上游对 stdout 的 `_IONBF` 同一处理 |

## 已废弃 / 已合并

| 补丁 | 上游版本 | 原因 |
|---|---|---|
| 0006（q4lite CUDA 11.4 / MSVC 19.29） | v0.2.45（引擎 0.1.97） | 上游退役独立的 `strata-q4-lite` 引擎，`.strata` 与 Qwen4 GGUF 统一走主引擎；补丁针对的 `q4_qsa_bw.cu` / `q4_serve_batch.hpp` 已删除 |
| 0008（0.2.10 临时引入的 layer-major 暂存保护） | v0.2.40（引擎 0.1.92） | 上游在 `lm_stage_plan.hpp` 用 `lm_max_grp_staged` 把每组暂存的非驻留专家数限制在 `stage_n/2` 以内，并补齐 `host_res` 与槽位指针检查；本地状态机模拟与 3060 真机实测（0.1.92 无补丁在 845/1,477/2,321/5,263 槽跑 3.9K/11.6K/34K 全新提示全部 HTTP 200）均确认上游已修复 |

## 生成补丁

```bash
# 在干净的上游 checkout 上修改后
git -C vendor/strata add -N <new files>
git -C vendor/strata diff > patches/0007-xxx.patch
```

补丁头部格式与检查项见 `docs/PATCHING.md`。
