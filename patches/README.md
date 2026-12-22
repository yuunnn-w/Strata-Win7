# 补丁系列

## 顺序

`series` 中的顺序就是应用顺序：

```text
0001-cuda11-api-compat.patch
0002-cxx17-compat.patch
0003-gdn-movmatrix-fallback.patch
0004-dflash2-enable.patch
0005-win7-cpu-sets.patch
0006-q4lite-cuda11.patch
0007-unbuffered-engine-stderr.patch
0008-layer-major-stage-guard.patch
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
| 0006 | q4lite CUDA 11.4 / MSVC 19.29 | 已验证 | FP8 软件类型、`Sl` 提到命名空间、CMake 注入兼容头；graph 调用由 0001 覆盖 |
| 0007 | 引擎 stderr 无缓冲 | 已验证 | MSVC 在 stderr 是管道时块缓冲，服务器读不到实时的 park/失败日志；与上游对 stdout 的 `_IONBF` 同一处理 |
| 0008 | layer-major 暂存越界保护 | 已验证 | 小专家缓存下预取节流会漏掉当前专家，把未驻留专家当常驻读 `host_res=-1` 得到空指针 blob；改为当前专家未暂存时强制 `stage_one(u)` |

## 已废弃 / 已合并

| 补丁 | 上游版本 | 原因 |
|---|---|---|
| （暂无） | | |

## 生成补丁

```bash
# 在干净的上游 checkout 上修改后
git -C vendor/strata add -N <new files>
git -C vendor/strata diff > patches/0006-xxx.patch
```

补丁头部格式与检查项见 `docs/PATCHING.md`。
