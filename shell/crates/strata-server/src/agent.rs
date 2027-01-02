//! Tuning tools: a schema of safe engine knobs, a comment-preserving TOML patcher, a
//! restart-with-rollback state machine and a small benchmark runner.
//!
//! Every tool is implemented here, in the server process: the page and any other local client
//! only call the HTTP endpoints.  The whitelist (SCHEMA) covers engine/vision tuning knobs and a few
//! string-valued `engine.env.STRATA_*` switches, and never includes host/port/keys, model paths or
//! executable paths, so an agent can tune performance but cannot move the model or open the
//! server up.  A new configuration is checked (READY + one token) before it is written, so the
//! file on disk is always one that started; a failed attempt restarts the previous configuration.
//! The web process itself never goes down with the engine.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::config::FileConfig;
use strata_engine::EngineConfig;
use crate::state::{AppState, Live};
use crate::vision::{VisionConfig, VisionService};

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub enum ValueKind {
    Int { min: i64, max: i64 },
    /// An integer or the string "auto".
    IntAuto { min: i64, max: i64 },
    Float { min: f64, max: f64 },
    Bool,
    Enum(&'static [&'static str]),
}

pub struct SchemaEntry {
    pub section: &'static str,
    pub key: &'static str,
    pub kind: ValueKind,
    pub unit: Option<&'static str>,
    pub default: Option<&'static str>,
    /// One-line summary for prompts; the full explanation stays in `zh`.
    pub brief: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub note: Option<&'static str>,
}

pub static SCHEMA: &[SchemaEntry] = &[
    SchemaEntry {
        section: "engine", key: "spec", brief: "投机验证窗口",
        kind: ValueKind::Int { min: 2, max: 16 },
        unit: Some("token"), default: Some("8"),
        zh: "投机解码验证窗口（请求值）。native pack 至少为 2；DFlash2 在 12G 实测 spec=8 最好，在 6G/8G 小专家缓存下 spec=4 反而比 8 快（窗口小、验证缓冲省显存）。开了 suffix / lookup 草稿时引擎报告的总窗口常比请求值宽 +2（mtp_max 保留请求值），判断是否生效看引擎信息，不要为了抵消它再改同一个值。窗口越大验证缓冲越占显存。",
        en: "Speculative verify window (requested). Engine widens its reported window by +2 with suffix lookup drafts; check mtp_max and engine info rather than compensating.",
        note: Some("改大后若显存不足，重启失败会自动回退。"),
    },
    SchemaEntry {
        section: "engine", key: "draft", brief: "投机类型",
        kind: ValueKind::Enum(&["dflash2", "auto", "mtp"]),
        unit: None, default: Some("dflash2"),
        zh: "投机解码来源：dflash2 用独立草稿模型（需 draft_model 和 mtp_draft_vocab，交付档已配）；mtp 用 MTP 草稿层（需要 --mtp 运行时目录，DFlash2 档默认未配 --mtp，切过去大概率失败回退）；auto 在 serve 下让两种草稿器都就绪、按请求选择（更占显存，多出的 MTP 常驻约 0.9 GiB）。",
        en: "Draft source: dflash2 (draft pack, configured), mtp (needs --mtp runtime dir, not configured in DFlash2 tiers), auto (keeps both current; costs ~0.9 GiB VRAM).",
        note: Some("只有确知配了 --mtp 目录才切 mtp。"),
    },
    SchemaEntry {
        section: "engine", key: "draft_conf", brief: "DFlash2 置信阈值",
        kind: ValueKind::Float { min: 0.05_f64, max: 1.0_f64 },
        unit: None, default: Some("0.35"),
        zh: "DFlash2 草稿置信度阈值：越低草稿越激进（接受率波动大），越高越保守。实测 0.35 综合较好。",
        en: "DFlash2 confidence threshold (0..1); lower is more aggressive.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft_cap", brief: "DFlash2 窗口上限",
        kind: ValueKind::Int { min: 0, max: 32 },
        unit: Some("token"), default: Some("0"),
        zh: "DFlash2 允许的最宽验证窗口（0 = 按显卡型号自动取默认，如桌面 Blackwell 15 GiB+ 为 8，其他常见卡为该卡默认）。显存紧或窗口过宽吃命中率时可调小限制。",
        en: "DFlash2 widest verify window cap (0 = engine default by card).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft_tap", brief: "草稿特征位置",
        kind: ValueKind::Enum(&["block-input", "output"]),
        unit: None, default: Some("block-input"),
        zh: "草稿模型读取主模型隐藏特征的位置。Qwen4 必须是 block-input，不要改。",
        en: "Draft feature tap point; Qwen4 must use block-input.",
        note: Some("非必要不要改。"),
    },
    SchemaEntry {
        section: "engine", key: "draft_fallback", brief: "DFlash2 失败回退",
        kind: ValueKind::Enum(&["none", "mtp"]),
        unit: None, default: Some("none"),
        zh: "DFlash2 启动失败时怎么办：none 直接报错（不额外占显存），mtp 回退加载 MTP 草稿层（需要 --mtp 目录，且多占约 0.9 GiB 显存）。",
        en: "What to do if DFlash2 fails to start: error out (none) or fall back to MTP (mtp).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft_rule", brief: "auto 草稿选择规则",
        kind: ValueKind::Enum(&["df2", "mtp", "learn"]),
        unit: None, default: None,
        zh: "只在 draft = auto 时生效：请求没指定 draft 时用哪种草稿规则（df2 优先 DFlash2，mtp 优先 MTP，learn 按历史接受率学选择）。draft 为 dflash2 时本项无效。",
        en: "When draft=auto, which drafter a request uses by default (df2, mtp, learn).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft_mtp_spec", brief: "auto 下 MTP 窗口",
        kind: ValueKind::Int { min: 2, max: 16 },
        unit: Some("token"), default: Some("4"),
        zh: "draft = auto 时 MTP 草稿的默认窗口大小（请求没带 draft_mtp_spec 时）。只在 draft=auto 时生效。",
        en: "MTP draft window used when draft=auto.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "draft_mtp_min_p", brief: "auto 下 MTP 置信度",
        kind: ValueKind::Float { min: 0.0_f64, max: 1.0_f64 },
        unit: None, default: Some("0.0"),
        zh: "draft = auto 走 MTP 时的草稿概率阈值（0 表示不额外过滤）。只在 draft=auto 时生效。",
        en: "MTP draft minimum probability when draft=auto.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "spec_min_p", brief: "MTP 扩窗概率阈值",
        kind: ValueKind::Float { min: 0.0_f64, max: 1.0_f64 },
        unit: None, default: Some("0"),
        zh: "MTP 草稿每多猜一个词至少需要的把握概率（DFlash2 模式下草稿截断主要看 draft_conf）。引擎 struct 默认 0，上游 setup 常写 0.5。",
        en: "MTP per-token draft probability threshold (struct default 0; setup often 0.5).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "mtp_max_t", brief: "MTP 窗口硬上限",
        kind: ValueKind::Int { min: 0, max: 16 },
        unit: Some("token"), default: Some("0"),
        zh: "MTP 验证窗口的最大 token 数硬上限（0 = 不单独限制，跟随 --spec / 默认策略）。调小可省验证显存。",
        en: "Hard cap on MTP verify window (0 = no separate cap).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "mtp_hnorm", brief: "MTP 隐状态归一化",
        kind: ValueKind::Enum(&["pooled", "stream"]),
        unit: None, default: Some("pooled"),
        zh: "MTP 草稿层隐藏输入的 RMS norm 方式：pooled 把四个流合并算一次，stream 每个流各算一次（对应上游 MTP 图结构变体）。影响草稿分布，非测速排查别动。",
        en: "MTP hidden-input norm grouping (pooled or stream).",
        note: Some("改了可能影响接受率，非必要不动。"),
    },
    SchemaEntry {
        section: "engine", key: "suffix_draft", brief: "后缀查找草稿窗口",
        kind: ValueKind::Int { min: 0, max: 64 },
        unit: Some("token"), default: Some("3"),
        zh: "prompt-lookup：回看上下文末尾最多 N token 内找重复片段做草稿（0 = 关闭查找草稿、纯靠主草稿器）。写代码/重复性文本多时可试 4–8；默认 3。开启时引擎会把总验证窗口加宽（上限 8）。",
        en: "Suffix prompt-lookup window (0 = off). Enabling it widens the engine's verify window up to 8.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "lookup_chain", brief: "lookup 链式追加数",
        kind: ValueKind::Int { min: 0, max: 7 },
        unit: Some("token"), default: Some("0"),
        zh: "在 MTP 草稿后再追加的 prompt-lookup 草稿个数（0 = 关闭；引擎限制 0..7，总窗口最多 8）。重复性高的编辑/生成任务可试 2–4，收益看接受率。",
        en: "Prompt-lookup drafts appended after MTP (0 = off, max 7, total window <=8).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "lookup_chain_min", brief: "lookup 最短匹配长",
        kind: ValueKind::Int { min: 3, max: 64 },
        unit: Some("token"), default: Some("3"),
        zh: "lookup_chain 追加草稿前要求上下文里已找到的最短匹配 token 数（引擎下限 3）。提高可减少误命中。",
        en: "Minimum context match length before lookup_chain extends a draft.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "lookup_max_t", brief: "lookup 窗口上限",
        kind: ValueKind::Int { min: 0, max: 16 },
        unit: Some("token"), default: None,
        zh: "prompt-lookup 验证窗口的 token 上限（0 = 关闭 prompt-lookup；不设时引擎在单卡 8 行构建默认 12）。",
        en: "Prompt-lookup window cap in tokens (0 = disable lookup).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "spec_long_ctx", brief: "长上下文草稿阈值",
        kind: ValueKind::Int { min: 0, max: 1048576 },
        unit: Some("token"), default: Some("0"),
        zh: "提示长度超过这个 token 数后，每轮固定只验证 1 个草稿（0 = 关闭此策略）。超长上下文下宽验证窗口常不划算，可用它省算力。",
        en: "Above this prompt length, speculate only 1 token per round (0 = off).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "parallel", brief: "并发槽位数",
        kind: ValueKind::Int { min: 1, max: 4 },
        unit: Some("槽"), default: Some("1"),
        zh: "并发槽位数（引擎 --batch N）。每个槽都要一份会话显存并摊薄专家缓存；交付四档都是单流（1）。多客户端同时请求时可试 2–4，但单请求速度通常会下降。",
        en: "Concurrent slots (engine --batch N); each slot costs session VRAM and expert cache.",
        note: Some("单流配置改成 >1 后若显存不足会自动回退。"),
    },
    SchemaEntry {
        section: "engine", key: "max_context", brief: "上下文窗口",
        kind: ValueKind::Int { min: 4096, max: 1048576 },
        unit: Some("token"), default: Some("262144"),
        zh: "模型上下文窗口大小（token）。KV 与部分验证缓冲随它增长；交付档 16 GB 为 512K，其余 256K。用户自测可用 1M（建议配较小 kv_resident 与 kv int8）。",
        en: "Model context window in tokens; KV and verify buffers scale with it.",
        note: Some("超出 512K 本项目未全面实测。"),
    },
    SchemaEntry {
        section: "engine", key: "kv", brief: "KV 精度",
        kind: ValueKind::Enum(&["int8", "fp16", "fp8", "q4_0", "k8v4"]),
        unit: None, default: Some("int8"),
        zh: "KV cache 存储格式：int8（默认，本机实测预填充最快）；fp16（精确、显存翻倍）；fp8（E4M3，和 int8 同为 1 字节但实测 12 GB 档预填充慢约 30%）；q4_0（旋转 4-bit，省 KV 显存但实测预填充慢约 11%，四格式里省显存最多）；k8v4（K int8 + V q4_0，省一部分 KV 显存，预填充略慢）。四种格式在 3060 + IQ3_S 上均实测可启动，抽样回答正常。",
        en: "KV cache format: int8, fp16, fp8 (E4M3), q4_0 (4-bit rotated, smaller, slightly lossier), k8v4 (int8 K + q4_0 V).",
        note: Some("换格式后用 run_benchmark 对比 prefill 与 decode，并抽查输出。"),
    },
    SchemaEntry {
        section: "engine", key: "kv_resident", brief: "KV 显存驻留数",
        kind: ValueKind::Int { min: 0, max: 1048576 },
        unit: Some("位置/层"), default: Some("0"),
        zh: "每层常驻显存的 KV 位置数，超出部分留在锁页内存按需换入；0 = 全部驻留显存。长上下文想省显存给专家缓存时可调小（如 16384，引擎开启流式驻留后有下限约束，太小引擎可能自动上调）。",
        en: "KV positions per layer kept in VRAM (0 = all in VRAM); smaller values free VRAM for experts on long contexts.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "kv_grow", brief: "KV 按需增长显存",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "KV 显存按需增长开关（--kv-grow）：请求用到多少 KV 才分配多少显存，其余先给专家缓存（要求单卡、已配 --expert-profile 且 kv_resident = 0 才生效——引擎源码要求 kv_resident <= 0）。本机 12g 实测（reserve=384）开它槽数 5398 vs 不开 5263，速度接近。",
        en: "Allocate KV VRAM on demand instead of preallocating for max_context, leaving more VRAM for experts initially.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vram_reserve_mib", brief: "显存预留",
        kind: ValueKind::Int { min: 0, max: 8192 },
        unit: Some("MiB"), default: Some("700"),
        zh: "为系统、桌面和其他程序预留的显存（MiB）。12G 实测写 384 最优（专家槽 5263、decode 快约 6–8%、26K 峰值仍余约 1.3 GB 物理显存）。6G/8G 小卡建议保持文件里不写这一项：不写时上游给默认 700 MiB 起步并启用小卡自适应（可自动降到 300 MiB 或按提示缓冲定价来保住可借用专家缓存），一旦显式写了数值就会关闭这套小卡自适应。",
        en: "VRAM reserved for system/other programs; expert_cache auto shrinks accordingly.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vram_elastic", brief: "弹性显存分段",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "启用专家缓存分段管理（--vram-elastic），之后可以在运行中调用 /v1/vram 让引擎临时让出或收回显存段（给其他程序腾显存）。需要配合 vram_segment_mib。",
        en: "Segmented expert cache for runtime VRAM borrow/release via /v1/vram.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vram_segment_mib", brief: "弹性显存分段大小",
        kind: ValueKind::Int { min: 128, max: 2048 },
        unit: Some("MiB"), default: Some("512"),
        zh: "vram_elastic 开启时专家缓存的分段粒度（MiB，默认 512）。段太小管理开销大，太大弹性差。",
        en: "Segment size (MiB) when vram_elastic is on.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "ram_keep_gib", brief: "内存保留下限(GiB)",
        kind: ValueKind::Float { min: 0.0_f64, max: 64.0_f64 },
        unit: Some("GiB"), default: Some("0.0"),
        zh: "给系统和其他程序至少保留的可用物理内存（GiB）。>0 时，若装载专家内存池后可用内存会跌破它，引擎会缩小池或改走文件读取。0 = 不额外设这条限制。",
        en: "Minimum free RAM (GiB) to keep for the system; >0 shrinks the RAM expert arena to respect it.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "expert_cache", brief: "显存专家槽数",
        kind: ValueKind::IntAuto { min: 0, max: 10240 },
        unit: Some("专家槽"), default: Some("auto"),
        zh: "驻留显存的专家槽数（共 10240 个专家，可写整数或 \"auto\" 按剩余显存自动决定）。命中率是解码速度的主要因素；调大专家槽会挤压 KV 和验证缓冲。",
        en: "Expert slots resident in VRAM (integer or \"auto\"); hit rate drives decode speed.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "ple_io", brief: "PLE 表读取方式",
        kind: ValueKind::Enum(&["direct", "mmap", "ram", "anon"]),
        unit: None, default: Some("direct"),
        zh: "PLE / n-gram 表（约 21.76 GB）的读取方式：direct 从 SSD 直读不占内存（生产推荐）；mmap 映射进文件缓存；ram 全部锁进物理内存；anon 读入可交换内存（比 ram 宽松但可能换页）。",
        en: "PLE table I/O: direct (SSD direct, no RAM), mmap, ram (locked RAM), anon (swappable RAM).",
        note: Some("表本身 21.76 GB：ram/anon/mmap 会大量占用内存，内存不够会导致系统变卡或启动失败回退。"),
    },
    SchemaEntry {
        section: "engine", key: "expert_cache_per_layer", brief: "分层专家槽",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "给每层独立分配专家槽（--expert-cache-per-layer）：避免靠前的层先来先占把全局槽位抢光（上游给出的例子中命中率明显改善）。原生 pack 上 N 仍是预算总量，分配方式变为按层分配。",
        en: "Give each layer its own share of expert cache slots instead of first-come-first-served globally.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "pcie_frac", brief: "漏专家 PCIe 比例",
        kind: ValueKind::Float { min: -1.0_f64, max: 1.0_f64 },
        unit: None, default: None,
        zh: "漏出显存的专家里走 PCIe 拷贝给 GPU 算的初始比例：0 = 尽量交给 CPU 算，1 = 全走 PCIe DMA，-1 = 用模型/后端默认起点（native pack 常为 0.55）。CPU 池在线自校准也会动态改它（--pcie-frac 显式设值后引擎以你的设定为基准）。",
        en: "Fraction of missed experts fetched over PCIe vs computed on CPU (-1 = default start).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "cpu_experts", brief: "CPU 漏专家池",
        kind: ValueKind::IntAuto { min: 0, max: 64 },
        unit: None, default: Some("auto"),
        zh: "专家不在显存时是否让 CPU 参与计算：\"auto\"（默认，实测 CPU 与 PCIe DMA 速度后自动调比例；专家 100% 驻留显存时不启任何线程）；0（或\"0\"不行，写整数 0）禁用 CPU 计算、纯 PCIe DMA；正整数 N 强制开 N 个 CPU 线程。",
        en: "CPU miss-expert pool mode: \"auto\" (self-calibrating), 0 (PCIe DMA only), or positive worker count N.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "adapt_min_gain", brief: "专家换入最小收益",
        kind: ValueKind::Float { min: 0.0_f64, max: 50.0_f64 },
        unit: None, default: Some("1.5"),
        zh: "自适应专家缓存换入一个专家要求的热度收益阈值（默认 1.5）。调高减少抖动换入，调低更积极换入。",
        en: "Minimum decayed-count gain to promote an expert into VRAM cache.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "adapt_swaps", brief: "单次换入上限",
        kind: ValueKind::Int { min: 1, max: 512 },
        unit: Some("槽/次"), default: Some("96"),
        zh: "每轮自适应最多交换多少个专家槽（默认 96）。调小减少单次拷贝抖动，调大追赶热点更快。",
        en: "Maximum expert swaps per adaptation step.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "adapt_every", brief: "自适应间隔轮数",
        kind: ValueKind::Int { min: 0, max: 1000 },
        unit: Some("轮"), default: Some("4"),
        zh: "每隔多少个解码轮做一次专家缓存自适应更新（默认 4）。0 = 固定缓存不更新。",
        en: "Decode rounds between expert-cache adaptation updates (0 = fixed).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "adapt_async", brief: "异步专家交换",
        kind: ValueKind::Int { min: 0, max: 1 },
        unit: None, default: Some("0"),
        zh: "自适应专家交换是否异步执行：1 = 强制异步重叠到窗口之间；0 = 交给引擎默认策略（写 0 后引擎自行决定是否异步）。非完全逐位一致运行。",
        en: "Async expert swaps (1 = force async, 0 = engine decides).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "pool_workers", brief: "CPU 专家线程数",
        kind: ValueKind::Int { min: 0, max: 64 },
        unit: Some("线程"), default: Some("0"),
        zh: "CPU 专家池工作线程数（0 = 自动，即除宿主循环核外的物理核数）。宿主 CPU 还要干别的活或线程数过多引起访存争抢时可手动调小。",
        en: "CPU expert pool worker threads (0 = auto: physical cores minus host loop core).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "pool_tasks", brief: "CPU 池批量任务数",
        kind: ValueKind::Int { min: 0, max: 512 },
        unit: None, default: Some("0"),
        zh: "CPU 专家池每个 GEMM 阶段的批量任务块数（0 = 自动约 3×线程数，上限见引擎）。一般保持 0。",
        en: "Batched task count per CPU expert phase (0 = auto).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "pool_affinity", brief: "CPU 池绑核策略",
        kind: ValueKind::Enum(&["all", "auto", "p-cores", "measure"]),
        unit: None, default: Some("all"),
        zh: "CPU 专家池线程绑核方式：all（每物理核一个，默认）、auto（混合架构优先 P 核）、p-cores（只绑 P 核及其超线程）、measure（在本机实测 all 与 p-cores 后选快的，启动多花约一秒）。",
        en: "CPU pool affinity mode (all, auto, p-cores, measure).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "host_core", brief: "宿主线程绑核",
        kind: ValueKind::Enum(&["first", "last", "sibling"]),
        unit: None, default: Some("first"),
        zh: "宿主解码循环线程放在哪里：first（第一个物理核，默认）、last（最后一个物理核，避开 GPU 中断常用核）、sibling（第一个核的超线程兄弟）。混合架构 CPU 上引擎可能自动忽略部分设置。",
        en: "Host loop thread core placement (first, last, sibling).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prefill", brief: "预填充分块",
        kind: ValueKind::IntAuto { min: 512, max: 32768 },
        unit: Some("token"), default: Some("auto"),
        zh: "提示词预填充的分块 token 数（\"auto\" 或整数）。auto 上限默认 8192；写整数（如 8192）固定分块。大块预填充吞吐高但显存峰值大、会挤占专家缓存。",
        en: "Prefill chunk size in tokens (\"auto\" or integer); larger chunks cost peak VRAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prefill_head_alias", brief: "读前卸载输出头",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "预填充新提示词时暂时卸载 native 输出头（LM head）腾显存，读完再装回（--prefill-head-alias）。长提示预填经常出现峰值显存不够时可开启，代价是每次读前多一步卸载/装载。",
        en: "Unload the output head during fresh prompt prefill to lower peak VRAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_mib", brief: "会话缓存内存(MiB)",
        kind: ValueKind::Int { min: 0, max: 65536 },
        unit: Some("MiB"), default: Some("4096"),
        zh: "多会话 KV 缓存的主机内存预算（MiB）。0 表示只保留当前会话；多个 Agent 会话交替时调大能直接命中 parked 会话省去重读。调太大会挤占系统物理内存。",
        en: "Host RAM budget for parking multiple conversations' KV (0 = keep only current).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_slots", brief: "会话缓存槽数",
        kind: ValueKind::Int { min: 1, max: 64 },
        unit: Some("槽"), default: Some("8"),
        zh: "内存里最多停放多少段已缓存会话（槽数）。多 Agent 轮流对话建议与 conversation_cache_mib 一起考虑。",
        en: "Maximum parked conversations in RAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_min_tokens", brief: "最小缓存长度",
        kind: ValueKind::Int { min: 0, max: 65536 },
        unit: Some("token"), default: Some("2048"),
        zh: "短于这个 token 数的会话不做 park 缓存（避免短杂问挤掉长会话的槽位）。我们四档设为 2048，日志 refused.short 计数就是它拒绝的。",
        en: "Conversations shorter than this many tokens are not parked.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_min_free_mib", brief: "缓存内存安全线",
        kind: ValueKind::Int { min: 0, max: 32768 },
        unit: Some("MiB"), default: Some("2560"),
        zh: "物理内存剩余低于这个 MiB 数时拒绝把新会话缓存在内存里（默认 2560）。机器上还跑其他大程序时调大它更稳。",
        en: "RAM floor in MiB below which parking in RAM is refused.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_park_gain", brief: "缓存前进阈值",
        kind: ValueKind::Int { min: 0, max: 65536 },
        unit: Some("token"), default: Some("256"),
        zh: "同一会话比上次缓存又前进了多少 token 才值得重新换出一份新快照（默认 0 换出每次；我们四档设 256，减少小幅追加造成的反复写快照）。",
        en: "Minimum tokens advanced since last snapshot to re-park a conversation.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_rewind_keep", brief: "回退保留前缀数",
        kind: ValueKind::Int { min: 0, max: 131072 },
        unit: Some("token"), default: Some("4096"),
        zh: "客户端发来更早历史（如去掉思考段重发）时，保留最近前缀可复用的重叠 token 数（上游设 4096 可减少无谓重读/缓存丢弃）。",
        en: "Tokens of overlap kept when a client rewinds history without reasoning.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_cache_swap_block_mib", brief: "KV 交换块大小",
        kind: ValueKind::Int { min: 0, max: 256 },
        unit: Some("MiB"), default: Some("0"),
        zh: "会话 KV 在显存与内存间按块交换的粒度（MiB，0 = 关闭分块交换，一次整体拷贝）。内存带宽/延迟调优项，通常保持 0。",
        en: "Swap block granularity (MiB) for moving conversation KV; 0 = off.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_spill_mib", brief: "会话落盘容量",
        kind: ValueKind::Int { min: 0, max: 524288 },
        unit: Some("MiB"), default: Some("32768"),
        zh: "SSD 会话落盘层的容量上限（MiB），0 = 关闭 SSD 落盘层。内存缓存不下的会话写到 sessions/ 目录，下次再聊起时从 SSD 恢复比重算提示快。",
        en: "Disk spill capacity (MiB) for parked conversations; 0 disables the SSD tier.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_spill_persist", brief: "落盘跨重启保留",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "开启后 SSD 落盘的会话在服务重启后仍然保留可复用（无参开关；要求已配 conversation_spill_mib 和目录）。注意换引擎版本后旧指纹不复用。",
        en: "Keep spilled conversations on disk across server restarts.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "conversation_spill_idle_s", brief: "空闲落盘秒数",
        kind: ValueKind::Int { min: 0, max: 86400 },
        unit: Some("秒"), default: Some("20"),
        zh: "配合落盘：空闲多少秒把当前会话和内存里还没落盘的 parked 会话写到 SSD（上游默认 20 秒），让重启也能恢复；0 = 不做空闲写出，只在正常停止或空间不够时写。",
        en: "Idle seconds before writing live/unspilled conversations to SSD (0 = no idle writes).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "session_min_free_mib", brief: "落盘磁盘安全线",
        kind: ValueKind::Int { min: 0, max: 65536 },
        unit: Some("MiB"), default: Some("4096"),
        zh: "磁盘可用空间低于这个 MiB 数时拒绝写出新的会话文件（默认 4096），防止塞满硬盘；0 表示不检查。",
        en: "Minimum free disk space (MiB) required before writing session files.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "session_save_reclaim", brief: "落盘内存回收",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "会话写盘发现内存不够时，允许回收未锁页的主机缓存腾内存（opt-in，--session-save-reclaim）。减少因内存紧张写盘失败的情况。",
        en: "Allow reclaiming unpinned host caches when saving sessions runs short of RAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prompt_cache", brief: "对话检查点份数",
        kind: ValueKind::Int { min: 0, max: 64 },
        unit: Some("份"), default: Some("6"),
        zh: "在内存保留多少份对话检查点（每份约百余 MiB 内存）。多份检查点让编辑历史/回溯更便宜，但占内存。",
        en: "Number of conversation checkpoints kept in RAM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prompt_cache_every", brief: "检查点间隔 token",
        kind: ValueKind::Int { min: 0, max: 1048576 },
        unit: Some("token"), default: Some("16384"),
        zh: "每读入多少个新 prompt token 额外存一个检查点（默认 16384，0 = 不按间隔存）。",
        en: "Interval (new prompt tokens) for saving extra checkpoints (0 = off).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prompt_cache_tail", brief: "末尾检查点",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "在提示末尾附近的块边界额外保留一个检查点（无参开关，默认关；开启后可加速末尾局部修改的复用）。",
        en: "Keep an extra checkpoint near the prompt tail.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "prompt_cache_spread", brief: "分散检查点",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "把检查点在上下文里分散分布而不是只按最近最少使用（无参开关）。客户端改写历史中后段时能少重读一些，我们四档默认开。",
        en: "Spread checkpoints across context instead of most-recent-only.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "short_read", brief: "短增量直读阈值",
        kind: ValueKind::Int { min: 0, max: 2048 },
        unit: Some("token"), default: Some("64"),
        zh: "新增提示短于这个 token 数时直接用单步解码路径读入而不走批量预填充（默认 64，0 = 关闭）。调太小会让中等长度增量走慢路径。",
        en: "Fresh prompts shorter than this use decode-step reads (0 = off).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_ADAPT_FETCH", brief: "自适应取数模式",
        kind: ValueKind::Enum(&["0", "1", "2"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_ADAPT_FETCH（值必须是字符串 \"0\"/\"1\"/\"2\"）。上游在显存 ≤13 GiB 的 sm_86/sm_89 卡（以及 ≤16 GiB 的 sm_120）上默认设为 \"2\"。设置后重启引擎生效，可对照测速。",
        en: "Engine env STRATA_ADAPT_FETCH (string): adaptive fetch mode (0/1/2); default \"2\" on low-VRAM sm_86/sm_89.",
        note: Some("环境变量值用字符串。"),
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_PF_GEMM_W8A8", brief: "W8A8 预填充 GEMM",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_PF_GEMM_W8A8：\"1\" 开启 W8A8 INT8 张量核预填充 GEMM，\"0\" 关闭。上游在 sm_80/sm_89/sm_90 默认开；sm_86（RTX 30 / A4000）自 v0.2.44 起因 128K 深上下文召回回退（上游 #10804）改为仅手动开启，四档默认不设。",
        en: "Engine env STRATA_PF_GEMM_W8A8: \"1\" on / \"0\" off; sm_86 no longer enables it by default since v0.2.44.",
        note: Some("sm_86 上强制开启可能损失 128K 深上下文召回。"),
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_PF_W8A8_CACHE", brief: "W8A8 权重缓存",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_PF_W8A8_CACHE：W8A8 预填充权重常驻显存缓存开关（\"0\" 关，其他值/不设为自动，在 VRAM 余量超过 3 GiB 时才缓存）。",
        en: "Engine env STRATA_PF_W8A8_CACHE: \"0\" disables persistent W8A8 weight cache.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_RTX30_Q4", brief: "RTX30 Q4 路径",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_RTX30_Q4：\"1\" 开启 RTX 30 / sm_86（RTX 30 / RTX A 系列）的 Q4 优化 fast 模式；上游自 v0.2.45 起在 sm_86 上不再默认开启（默认不设 = 关闭），需要显式设 \"1\" 才走这条路径；\"0\" 是总开关（连同 _EXACT 一起关掉）。",
        en: "Engine env STRATA_RTX30_Q4: \"1\" enables the sm_86 Q4 fast path; no longer on by default since v0.2.45; \"0\" is the master off switch.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_KQP_CUDA", brief: "KQP CUDA 核",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_KQP_CUDA：\"1\" 开启 KQP CUDA 投影核（EXACT 模式，上游 sm_86/sm_89 默认 \"1\"），\"0\" 关闭。",
        en: "Engine env STRATA_KQP_CUDA: \"1\" on / \"0\" off; on by default on sm_86/sm_89.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_KQP_CUDA_EXACT", brief: "KQP 精确路径",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_KQP_CUDA_EXACT：\"1\" 强制 KQP CUDA 精确顺序模式（覆盖 FAST 模式，可单独设置），\"0\" 关闭。上游默认不设。",
        en: "Engine env STRATA_KQP_CUDA_EXACT: \"1\" forces exact mode (overrides FAST); not set by default.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_KQP_PARALLEL", brief: "KQP 并行路径",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_KQP_PARALLEL：\"1\" 开启 KQP 并行调度路径（默认关；在匹配的 sm_80+ 卡上默认走 EXACT 模式），\"0\" 关闭。",
        en: "Engine env STRATA_KQP_PARALLEL: \"1\" enables the parallel KQP path (off by default).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_DEFAULTS", brief: "旧版默认总开关",
        kind: ValueKind::Enum(&["0", "026"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_DEFAULTS：\"026\" 把上游自 v0.2.7 起改动的默认开关一次性退回 v0.2.6 行为（做新旧默认对照测速首选），\"0\"（或不设）恢复新版默认。单独特定的 STRATA_* 值仍优先于它。",
        en: "Engine env STRATA_DEFAULTS: \"026\" rolls back defaults to v0.2.6 behavior; \"0\" restores current defaults.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_ADAPT_PROMPT_WARM", brief: "提示路由预热缓存",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: Some("1"),
        zh: "引擎环境变量 STRATA_ADAPT_PROMPT_WARM：默认 \"1\" 开，按提示词路由统计预热专家热度分让热专家尽快入显存；\"0\" 关闭。",
        en: "Engine env STRATA_ADAPT_PROMPT_WARM: \"1\" (default on) / \"0\" (off).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_PF_ALIAS", brief: "预填充缓冲别名",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: Some("0"),
        zh: "引擎环境变量 STRATA_PF_ALIAS：\"1\" 开启预填充 scratch 缓冲别名复用以降低峰值显存（默认 \"0\" 关），\"0\" 关闭。显存峰值紧张可试。",
        en: "Engine env STRATA_PF_ALIAS: \"1\" aliases prefill scratch buffers to save peak VRAM; \"0\" off.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_UNIFIED_STARTUP", brief: "统一启动通道",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: Some("1"),
        zh: "引擎环境变量 STRATA_UNIFIED_STARTUP：默认 \"1\" 开启统一启动通道，启动时一次整层读取同时填 GPU 专家缓存和内存补集，缩短加载时间；\"0\" 退回旧的两次读取流程，仅用于对照或排查启动问题。",
        en: "Engine env STRATA_UNIFIED_STARTUP: \"1\" (default) unified startup pass; \"0\" restores the old two-pass flow.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_RTX30_Q4_EXACT", brief: "RTX30 Q4 精确模式",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_RTX30_Q4_EXACT：\"1\" 在验证过的 sm_86 卡上启用 RTX30 Q4 精确模式（贪心 temp=0 与 stock 位级一致），可单独设置；与 STRATA_RTX30_Q4=1 同设时覆盖 fast 模式；STRATA_RTX30_Q4=0 是总开关（关了它两者都无效）。上游默认不设。",
        en: "Engine env STRATA_RTX30_Q4_EXACT: \"1\" exact RTX30 mode on validated sm_86 (bit-identical at greedy); alone or with STRATA_RTX30_Q4=1; not set by default.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_KQP_CUDA_FAST", brief: "KQP FAST 模式",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_KQP_CUDA_FAST：\"1\" 开启 KQP CUDA 的 FAST 模式（要求 STRATA_KQP_CUDA=1 且 STRATA_KQP_CUDA_EXACT 未设或为 0，EXACT 优先）。上游 sm_86 默认 \"1\"，\"0\" 关闭回到精确 KQP 路径。",
        en: "Engine env STRATA_KQP_CUDA_FAST: \"1\" FAST KQP mode (needs STRATA_KQP_CUDA=1 and EXACT unset/0); default \"1\" on sm_86.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_KV_AUTO_RESIDENT", brief: "KV 自动驻留/溢出",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: Some("1"),
        zh: "引擎环境变量 STRATA_KV_AUTO_RESIDENT：默认 \"1\" 开——显存紧张时自动把 KV 溢出到主机内存；\"0\" 关闭，KV 全部留在显存（显存不够可能启动失败，但 256K 大上下文时避免 KV 换入换出）。关掉前先确认显存余量够整个上下文。",
        en: "Engine env STRATA_KV_AUTO_RESIDENT: \"1\" (default) auto KV spill to host RAM when VRAM is tight; \"0\" disables (all KV in VRAM).",
        note: Some("关掉前先确认显存余量够整个上下文。"),
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_RESIDENT_HEADROOM_GIB", brief: "RAM 副本保留内存",
        kind: ValueKind::Enum(&["4", "6", "8", "12", "16"]),
        unit: Some("GiB"), default: Some("8"),
        zh: "引擎环境变量 STRATA_RESIDENT_HEADROOM_GIB：RAM 专家副本保留的空闲内存（Windows 默认 8 GiB，其他平台 4 GiB）。内存小的机器调低可让更多专家驻留内存（少读盘），调高更安全。",
        en: "Engine env STRATA_RESIDENT_HEADROOM_GIB: free RAM kept for the RAM-copy fallback (default 8 GiB Windows, 4 elsewhere).",
        note: Some("环境变量值用字符串。"),
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_PREFILL_CPU_SHARE", brief: "预填充 CPU 分担",
        kind: ValueKind::Enum(&["0", "auto", "0.25", "0.5", "0.75"]),
        unit: None, default: Some("auto"),
        zh: "引擎环境变量 STRATA_PREFILL_CPU_SHARE：预填充时把路由到少量 token 的非驻留专家交给空闲 CPU 专家池算而不走 PCIe（\"auto\" 按实测时间自动分配，固定值 0..1 指定比例，\"0\" 关闭）。单卡 CUDA 构建默认按 auto 开（<1024 token 的块）；输出与关闭时略有数值差异（KL≈0.004）。",
        en: "Engine env STRATA_PREFILL_CPU_SHARE: \"auto\" / fixed share (0..1) / \"0\" off; default auto on single-GPU CUDA builds.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_NATIVE_DENSE_ARENA", brief: "稠密矩阵单块显存",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: Some("1"),
        zh: "引擎环境变量 STRATA_NATIVE_DENSE_ARENA：CUDA/HIP 默认 \"1\" 开——所有稠密投影矩阵放进一块连续显存（省碎片、多出约 0.5 GiB 给专家槽，上游在 sm_86 验证过位级一致）；\"0\" 关闭回到逐个 cudaMalloc。",
        en: "Engine env STRATA_NATIVE_DENSE_ARENA: \"1\" (default on CUDA/HIP) one contiguous VRAM slab for dense matrices; \"0\" legacy.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_Q8_PACKED", brief: "Q8 打包布局",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_Q8_PACKED：\"1\" 把 Q8_0 矩阵重排成 packed 布局（无损，decode 约 +2%）；需要额外约 1.9 GiB 显存存第二份副本（约等于 658 个专家槽），显存紧的 6g/8g/12g 档可能得不偿失。上游默认不设。",
        en: "Engine env STRATA_Q8_PACKED: \"1\" lossless packed Q8_0 layout (+~2% decode, costs ~1.9 GiB VRAM); unset by default.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_SPEC_COST", brief: "投机窗口代价自适应",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_SPEC_COST：\"1\" 开启按代价自适应的投机窗口（上游 v0.2.45 起在 sm_86 默认 \"1\"，Ampere 实测 +2.6..+9.8%）；\"0\" 退回固定窗口规则。",
        en: "Engine env STRATA_SPEC_COST: \"1\" cost-aware adaptive speculative window (default \"1\" on sm_86 since v0.2.45); \"0\" fixed rule.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_QSA_SELECT_H16", brief: "QSA 选块 H16 核",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_QSA_SELECT_H16：\"1\" 在 sm_80+ 上启用 QSA 稀疏注意力选块的 H16 核，深上下文（约 512K）时选块 HBM 流量约降到 1/2–1/3；上游在 sm_120 默认开，sm_86 默认不设；STRATA_EXACT=1 时强制关闭。",
        en: "Engine env STRATA_QSA_SELECT_H16: \"1\" H16 QSA block-selection kernel on sm_80+ (2-3x less HBM traffic at 512K); default on sm_120 only.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_DF2_HEAD_Q4", brief: "DFlash2 草稿头 Q4 存储",
        kind: ValueKind::Enum(&["0", "1", "2"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_DF2_HEAD_Q4：把 DFlash2 草稿头权重转成 Q4_0 行存储以省显存（0 关、1 按行、2 平面布局，需词表宽是 512 的倍数且非 tree 模式）；CUDA 默认 0。省出的显存可多驻留专家槽，但草稿头精度下降可能略降接受率，需实测。",
        en: "Engine env STRATA_DF2_HEAD_Q4: 0 off (default on CUDA), 1 Q4_0 rows, 2 planar Q4_0 draft head; saves VRAM, may lower draft acceptance.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_DF2_TREE16_CAL", brief: "DFlash2 Tree-16 校准",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_DF2_TREE16_CAL：\"1\" 开启校准过的 DFlash2 Tree-16 树状验证（上游在 ≥20 GiB 的 Ampere/Ada 默认开，RTX 3090 实测 +20.6% 且无损）；12/16 GiB 卡默认不设，可手动试。",
        en: "Engine env STRATA_DF2_TREE16_CAL: \"1\" calibrated DFlash2 Tree-16 verify (default on >=20 GiB Ampere/Ada); opt-in on smaller cards.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_PLE_BATCH_FUSED", brief: "PLE 批量后处理融合",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_PLE_BATCH_FUSED：\"1\" 把批量 PLE 后处理融进一个核（上游在 Ada sm_89 默认开；sm_86 默认不设）。",
        en: "Engine env STRATA_PLE_BATCH_FUSED: \"1\" fused batch PLE post-ops (default on Ada; opt-in on sm_86).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_PLE_DEDUP", brief: "PLE 重复行去重",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_PLE_DEDUP：\"1\"（默认）读取 PLE 表时把同一批里重复的 n-gram 行去重只读一次；\"0\" 关闭。",
        en: "Engine env STRATA_PLE_DEDUP: \"1\" (default) dedups repeated PLE table rows per batch; \"0\" off.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_AMPERE_I8_WCACHE_MIB", brief: "Ampere INT8 权重缓存",
        kind: ValueKind::Enum(&["0", "512", "1024", "2048"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_AMPERE_I8_WCACHE_MIB：Ampere sm_80/sm_86 上 W8A8 预填充（需 STRATA_PF_GEMM_W8A8=1）的 INT8 权重常驻缓存上限，单位 MiB（默认 512，受 256 MiB 空闲显存下限保护）；只在开了 PF_GEMM_W8A8 时才有意义。",
        en: "Engine env STRATA_AMPERE_I8_WCACHE_MIB: MiB cap for the Ampere W8A8 prefill weight cache (default 512; only with STRATA_PF_GEMM_W8A8=1).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_MMVQ_IL_75_PF", brief: "Turing 预取表",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_MMVQ_IL_75_PF：\"1\" 在 sm_75（GTX 16 / RTX 20）上启用提升加载的精确整数预取表（位级一致，默认关）。",
        en: "Engine env STRATA_MMVQ_IL_75_PF: \"1\" hoisted-load exact-integer prefetch table on sm_75 (bit-exact, opt-in).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_EXPERT_CACHE_BANKED", brief: "专家缓存分块布局",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_EXPERT_CACHE_BANKED：\"1\" 专家缓存用分块（banked slabs）布局而不是 VMM 统一映射；CUDA 上无 VMM 时本来就会回退到它，显式设 1 可强制。",
        en: "Engine env STRATA_EXPERT_CACHE_BANKED: \"1\" force banked-slab expert cache instead of VMM.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_FILE_CACHE_MIB", brief: "文件层专家 RAM 缓存",
        kind: ValueKind::Enum(&["0", "1024", "2048", "4096", "8192"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_FILE_CACHE_MIB：给 SSD/文件层专家源开一块固定大小的常驻内存缓存，单位 MiB（直接映射、整块 blob 缓存；不设或 \"0\" = 关闭，默认关）。显存小、专家大量从 SSD 读的机器（6g/8g）可以试，会占用系统内存。",
        en: "Engine env STRATA_FILE_CACHE_MIB: fixed RAM cache (MiB) for the file/SSD expert tier; 0/unset = off (default).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_HC_TRIGGER", brief: "HC 读取触发时机",
        kind: ValueKind::Enum(&["late", "early", "never"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_HC_TRIGGER：超连接（HC）读取核触发下游核的时机，late（默认）/ early / never；上游在 sm_120 默认 early，sm_86 默认 late。",
        en: "Engine env STRATA_HC_TRIGGER: late (default) / early / never — when the hyper-connection read kernel triggers the next kernel.",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_QSA_INDEX_FUSE", brief: "QSA 索引融合发射",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_QSA_INDEX_FUSE：\"1\" 把 QSA 索引的投影、尾拷贝、追加、norm+rope 合成一次发射（上游在 sm_120 默认开；sm_86 默认不设）。",
        en: "Engine env STRATA_QSA_INDEX_FUSE: \"1\" fuse QSA index products/tail copy/append/norm+rope into one launch (default sm_120).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_L2_LOADER", brief: "L2 预取专家块数",
        kind: ValueKind::Enum(&["0", "4", "8", "16"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_L2_LOADER：全驻留窗口里用空闲显存带宽把下一层专家预取进 L2 的块数（0/不设 = 关；上游在 sm_120 默认 8）。",
        en: "Engine env STRATA_L2_LOADER: blocks of next-layer experts prefetched into L2 (0/unset = off; default 8 on sm_120).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_ROUTER_FUSE", brief: "路由融合发射",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_ROUTER_FUSE：\"1\" 把路由投影、top-8 与 plan 合成一次发射（1..32 token；上游在 sm_120 默认开；sm_86 默认不设）。",
        en: "Engine env STRATA_ROUTER_FUSE: \"1\" fuse router product + top-8 + plan into one launch (default sm_120).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_LATE_Z", brief: "late-Z 乘序",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_LATE_Z：\"1\" 用 late-Z 乘序的核替换（同 bit；上游在 sm_120 默认开；sm_86 默认不设）。",
        en: "Engine env STRATA_LATE_Z: \"1\" late-Z product order kernel (bit-identical; default sm_120).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "env.STRATA_GATE_LOW", brief: "gate 流低优先级",
        kind: ValueKind::Enum(&["0", "1"]),
        unit: None, default: None,
        zh: "引擎环境变量 STRATA_GATE_LOW：\"1\" 让 gate 侧流跑在低优先级（需配合 STRATA_GRAPH_PRIO；上游在 sm_120 默认开）。",
        en: "Engine env STRATA_GATE_LOW: \"1\" run the gate-side stream at low priority (with STRATA_GRAPH_PRIO; default sm_120).",
        note: None,
    },
    SchemaEntry {
        section: "engine", key: "vision", brief: "引擎接受图片",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "引擎接受图片输入（--vision 无参开关）。false 时不给引擎传 --vision，图片请求会被拒绝。要和 vision.enabled 配合。",
        en: "Lets the engine accept image input; keep in sync with vision.enabled.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "enabled", brief: "启用视觉编码器",
        kind: ValueKind::Bool,
        unit: None, default: Some("true"),
        zh: "启用 strata-vision 图片编码器（mmproj）。与 engine.vision 同时开启才有完整图片输入。",
        en: "Run the strata-vision image encoder; pair with engine.vision.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "gpu", brief: "视觉编码器用 GPU",
        kind: ValueKind::Bool,
        unit: None, default: Some("false"),
        zh: "图片编码器跑在 GPU 上（true）还是 CPU（false，默认不占显存）。开 GPU 编码更快但 mmproj 约占 1 GB 显存，小显存卡慎开。",
        en: "Run the image encoder on GPU (faster, ~1 GB VRAM) or CPU.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "threads", brief: "视觉编码线程数",
        kind: ValueKind::Int { min: 1, max: 64 },
        unit: Some("线程"), default: Some("8"),
        zh: "CPU 图片编码的线程数（默认 8；多核机器如 24 线程 CPU 可试 12）。",
        en: "Threads for CPU image encoding.",
        note: None,
    },
    SchemaEntry {
        section: "vision", key: "max_tokens", brief: "图片编码 token 上限",
        kind: ValueKind::Int { min: 16, max: 8192 },
        unit: Some("token"), default: Some("300"),
        zh: "strata-vision 每张图片最多输出的 token 数（默认 300）。调高保留更多图像细节，但图片在上下文里占的位置和编码耗时也会增加。",
        en: "Maximum vision tokens per image produced by strata-vision.",
        note: None,
    },
];

fn entry(section: &str, key: &str) -> Option<&'static SchemaEntry> {
    SCHEMA.iter().find(|e| e.section == section && e.key == key)
}

fn schema_value_json(e: &SchemaEntry, current: Option<&toml::Value>) -> Value {
    let kind = match e.kind {
        ValueKind::Int { min, max } => json!({"type": "integer", "minimum": min, "maximum": max}),
        // JSON Schema has no "integer or auto": the union says it exactly, and `minimum`/`maximum`
        // stay next to it so a prompt can print one range.
        ValueKind::IntAuto { min, max } => json!({
            "type": ["integer", "string"],
            "minimum": min,
            "maximum": max,
            "anyOf": [
                {"type": "integer", "minimum": min, "maximum": max},
                {"type": "string", "enum": ["auto"]},
            ],
        }),
        ValueKind::Float { min, max } => json!({"type": "number", "minimum": min, "maximum": max}),
        ValueKind::Bool => json!({"type": "boolean"}),
        ValueKind::Enum(values) => json!({"type": "string", "enum": values}),
    };
    json!({
        "path": format!("{}.{}", e.section, e.key),
        "section": e.section,
        "key": e.key,
        "kind": kind,
        "unit": e.unit,
        "default": schema_default(e),
        "brief": e.brief,
        "zh": e.zh,
        "en": e.en,
        "note": e.note,
        "current": current,
    })
}

/// The default as a JSON value of the entry's own type: `"8"` as `8`, `"false"` as `false`, so a
/// model that copies the value into a change passes validation instead of failing on a string.
fn schema_default(e: &SchemaEntry) -> Value {
    let Some(raw) = e.default else {
        return Value::Null;
    };
    match e.kind {
        ValueKind::Int { .. } | ValueKind::IntAuto { .. } => raw
            .parse::<i64>()
            .map(|i| json!(i))
            .unwrap_or_else(|_| json!(raw)),
        ValueKind::Float { .. } => raw
            .parse::<f64>()
            .map(|f| json!(f))
            .unwrap_or_else(|_| json!(raw)),
        ValueKind::Bool => json!(raw.eq_ignore_ascii_case("true")),
        ValueKind::Enum(_) => json!(raw),
    }
}

// ---------------------------------------------------------------------------
// Changes and validation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Change {
    pub section: String,
    pub key: String,
    pub value: toml::Value,
}

impl Change {
    pub fn path(&self) -> String {
        format!("{}.{}", self.section, self.key)
    }

    fn display_value(&self) -> String {
        match &self.value {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
}

/// Parse and validate the `{set: {"engine.spec": 6, ...}}` body of a tool call (the older shape,
/// kept for one release; `changes: [{path, value}]` is the generated schema and wins when both
/// are present).
pub fn parse_changes(set: &Map<String, Value>) -> Result<Vec<Change>, String> {
    if set.is_empty() {
        return Err("set 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into());
    }
    let mut out = Vec::new();
    for (path, value) in set {
        out.push(change_of(path, value)?);
    }
    out.sort_by(|a, b| a.path().cmp(&b.path()));
    Ok(out)
}

/// Parse the body of a tool call: `changes` (`[{path, value}]`, or a `{path: value}` map / a JSON
/// string holding either) first, then the older `set` map.
pub fn parse_request(changes: Option<&Value>, set: Option<&Map<String, Value>>) -> Result<Vec<Change>, String> {
    if let Some(changes) = changes.filter(|v| !v.is_null()) {
        return parse_change_list(changes);
    }
    if let Some(set) = set {
        return parse_changes(set);
    }
    Err("changes 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into())
}

/// `[{path, value}]`; a `{path: value}` map and a JSON string of either are accepted too, because
/// small models sometimes double-encode the argument.
pub fn parse_change_list(value: &Value) -> Result<Vec<Change>, String> {
    match value {
        Value::String(text) => {
            let parsed: Value = serde_json::from_str(text)
                .map_err(|e| format!("changes 不是合法 JSON（{e}）；格式为 [{{\"path\": \"engine.spec\", \"value\": 6}}]"))?;
            parse_change_list(&parsed)
        }
        Value::Array(items) => {
            if items.is_empty() {
                return Err("changes 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into());
            }
            let mut out = Vec::new();
            for item in items {
                let path = item
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "changes 里的每一项都要有字符串 path；格式为 {\"path\": \"engine.spec\", \"value\": 6}".to_string())?;
                let value = item.get("value").ok_or_else(|| format!("{path}: 缺少 value"))?;
                out.push(change_of(path, value)?);
            }
            out.sort_by(|a, b| a.path().cmp(&b.path()));
            Ok(out)
        }
        Value::Object(map) => {
            if map.is_empty() {
                return Err("changes 为空：至少给出一个要修改的配置项；可调项见 get_config_schema".into());
            }
            // A lone `{"path": ..., "value": ...}` (the array's item, unwrapped) is one change.
            if map.get("path").is_some_and(Value::is_string) && map.contains_key("value") {
                return parse_change_list(&Value::Array(vec![value.clone()]));
            }
            let mut out = Vec::new();
            for (path, value) in map {
                out.push(change_of(path, value)?);
            }
            out.sort_by(|a, b| a.path().cmp(&b.path()));
            Ok(out)
        }
        _ => Err("changes 需要数组：[{\"path\": \"engine.spec\", \"value\": 6}]；可调项见 get_config_schema".into()),
    }
}

/// One `path`/`value` pair, checked against its schema entry.
fn change_of(path: &str, value: &Value) -> Result<Change, String> {
    let (section, key) = path
        .split_once('.')
        .ok_or_else(|| format!("{path}: 期望 section.key（例如 engine.spec），收到 {path}；可调项见 get_config_schema"))?;
    let e = entry(section, key)
        .ok_or_else(|| format!("{path}: 不在可调范围内；可调项见 get_config_schema"))?;
    let got = |expected: &str| format!("{path}: 期望 {expected}，收到 {}；可调项见 get_config_schema", show_value(value));
    let tv = match e.kind {
        ValueKind::Int { min, max } => {
            let i = value.as_i64().ok_or_else(|| got(&format!("整数 {min}..={max}")))?;
            if i < min || i > max {
                return Err(got(&format!("整数 {min}..={max}")));
            }
            toml::Value::Integer(i)
        }
        ValueKind::IntAuto { min, max } => {
            if value.as_str() == Some("auto") {
                toml::Value::String("auto".into())
            } else {
                let i = value
                    .as_i64()
                    .ok_or_else(|| got(&format!("整数 {min}..={max} 或 \"auto\"")))?;
                if i < min || i > max {
                    return Err(got(&format!("整数 {min}..={max} 或 \"auto\"")));
                }
                toml::Value::Integer(i)
            }
        }
        ValueKind::Float { min, max } => {
            let f = value.as_f64().ok_or_else(|| got(&format!("数值 {min}..={max}")))?;
            if !f.is_finite() || f < min || f > max {
                return Err(got(&format!("数值 {min}..={max}")));
            }
            toml::Value::Float(f)
        }
        ValueKind::Bool => toml::Value::Boolean(value.as_bool().ok_or_else(|| got("true/false"))?),
        ValueKind::Enum(values) => {
            let s = value.as_str().ok_or_else(|| got(&enum_expected(values)))?;
            if !values.contains(&s) {
                return Err(got(&enum_expected(values)));
            }
            toml::Value::String(s.to_string())
        }
    };
    Ok(Change {
        section: section.to_string(),
        key: key.to_string(),
        value: tv,
    })
}

fn enum_expected(values: &[&str]) -> String {
    values.iter().map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join("|")
}

fn show_value(value: &Value) -> String {
    match value {
        Value::String(s) => format!("\"{s}\""),
        Value::Null => "null".into(),
        other => {
            let text = other.to_string();
            if text.len() > 60 {
                let mut end = 60;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}…", &text[..end])
            } else {
                text
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Comment-preserving TOML patching
// ---------------------------------------------------------------------------

fn format_value(v: &toml::Value) -> String {
    match v {
        toml::Value::Integer(i) => i.to_string(),
        toml::Value::Float(f) => {
            if f.fract() == 0.0 {
                format!("{f:.1}")
            } else {
                f.to_string()
            }
        }
        toml::Value::Boolean(b) => b.to_string(),
        toml::Value::String(s) => format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")),
        other => other.to_string(),
    }
}

/// The trailing ` # comment` of a line, ignoring `#` inside quoted strings.
fn trailing_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut escaped = false;
    for (i, b) in bytes.iter().enumerate() {
        let c = *b as char;
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_str => escaped = true,
            '"' => in_str = !in_str,
            '#' if !in_str => return &line[i..],
            _ => {}
        }
    }
    ""
}

/// The line without its trailing comment (the comment is re-appended when a value is replaced).
fn code_of(line: &str) -> &str {
    let comment = trailing_comment(line);
    &line[..line.len() - comment.len()]
}

/// Replace (or insert) `key = value` lines inside their `[section]`, leaving every other byte —
/// comments included — untouched.  A missing section is appended at the end.
pub fn patch_toml(text: &str, changes: &[Change]) -> Result<String, String> {
    let crlf = text.contains("\r\n");
    let newline = if crlf { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.split('\n').map(|l| l.trim_end_matches('\r').to_string()).collect();
    if lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    // Section spans: (name, first body line, end-exclusive). A `# note` after the header is allowed.
    let mut spans: Vec<(String, usize, usize)> = Vec::new();
    let mut current: Option<(String, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = code_of(line).trim();
        if t.starts_with('[') && t.ends_with(']') && !t.starts_with("[[") {
            let name = t.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            if let Some((prev, start)) = current.take() {
                spans.push((prev, start, i));
            }
            current = Some((name, i + 1));
        }
    }
    if let Some((prev, start)) = current.take() {
        spans.push((prev, start, lines.len()));
    }

    for change in changes {
        let key_variants = [change.key.clone(), change.key.replace('_', "-")];
        let mut replaced = false;
        if let Some((_, start, end)) = spans.iter().find(|(name, _, _)| name == &change.section) {
            let (start, end) = (*start, *end);
            for i in start..end {
                let line = &lines[i];
                let body = line.trim_start();
                for key in &key_variants {
                    if let Some(after_key) = body.strip_prefix(key.as_str()) {
                        let after_key = after_key.trim_start();
                        if after_key.starts_with('=') {
                            let indent = &line[..line.len() - body.len()];
                            let comment = trailing_comment(line);
                            let suffix = if comment.is_empty() { String::new() } else { format!(" {comment}") };
                            lines[i] = format!("{indent}{} = {}{suffix}", change.key, format_value(&change.value));
                            replaced = true;
                            break;
                        }
                    }
                }
                if replaced {
                    break;
                }
            }
            if !replaced {
                // Insert at the end of the section (before the next header / end of file).
                lines.insert(end, format!("{} = {}", change.key, format_value(&change.value)));
                for span in spans.iter_mut() {
                    if span.1 > end {
                        span.1 += 1;
                    }
                    if span.2 >= end {
                        span.2 += 1;
                    }
                }
                replaced = true;
            }
        }
        if !replaced {
            lines.push(format!("[{}]", change.section));
            lines.push(format!("{} = {}", change.key, format_value(&change.value)));
            spans.push((change.section.clone(), lines.len(), lines.len()));
        }
    }
    let mut out = lines.join(newline);
    out.push_str(newline);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Config snapshots and the restart state machine
// ---------------------------------------------------------------------------

fn config_path(state: &Arc<AppState>) -> Result<PathBuf, String> {
    state
        .settings
        .config_path
        .clone()
        .ok_or_else(|| "服务器不是用 --config 启动的，没有可修改的配置文件".into())
}

pub fn hash_text(text: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// `expected_hash` is optional, but when the client sends one the file must still have it.
fn stale_hash(expected: Option<&str>, current: &str) -> bool {
    expected.is_some_and(|e| e != current)
}

fn load_file_config(text: &str, path: &Path) -> Result<FileConfig, String> {
    let mut cfg: FileConfig = toml::from_str(text).map_err(|e| format!("修改后的配置无法解析: {e}"))?;
    cfg.base_dir = path.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    Ok(cfg)
}

fn engine_config_of(state: &Arc<AppState>, file: &FileConfig) -> EngineConfig {
    let current = state.engine.current_cfg();
    // The server's --parallel N is the engine's --batch N (main.rs does the same at startup).
    let args: Vec<String> = file
        .engine_argv()
        .into_iter()
        .map(|a| if a == "--parallel" { "--batch".to_string() } else { a })
        .collect();
    EngineConfig {
        exe: file.engine_exe().unwrap_or(current.exe),
        args,
        env: file.engine.env.clone(),
        startup_timeout: current.startup_timeout,
        log_path: current.log_path,
        serve_flag: current.serve_flag,
    }
}

fn parallel_of(file: &FileConfig) -> u32 {
    let argv = file.engine_argv();
    let find = |flag: &str| {
        argv.iter()
            .position(|a| a == flag)
            .and_then(|i| argv.get(i + 1))
            .and_then(|v| v.parse::<u32>().ok())
    };
    find("--batch").or_else(|| find("--parallel")).unwrap_or(1).max(1)
}

fn live_of(state: &Arc<AppState>, file: &FileConfig) -> Live {
    let mut live = Live::of(&state.settings);
    let argv = file.engine_argv();
    let ctx = ["--max-context", "--max-ctx"]
        .iter()
        .find_map(|flag| {
            argv.iter()
                .position(|a| a == flag)
                .and_then(|i| argv.get(i + 1))
                .and_then(|v| v.parse::<u32>().ok())
        })
        .unwrap_or(live.ctx);
    live.ctx = ctx;
    live.engine_args = argv.len();
    live.vision_enabled = file.vision.enabled;
    live.vision_exe = file.vision_exe();
    live.mmproj = file.vision_mmproj();
    live.vision_model = file.vision.model.as_ref().map(|p| file.resolve(p));
    live.vision_gpu = file.vision.gpu;
    live.vision_max_tokens = file.vision.max_tokens;
    live.vision_threads = file.vision.threads;
    live
}

fn vision_config_of(live: &Live) -> VisionConfig {
    VisionConfig {
        exe: live.vision_exe.clone().unwrap_or_default(),
        prefix: Vec::new(),
        mmproj: live.mmproj.clone().unwrap_or_default(),
        model: live.vision_model.clone(),
        gpu: live.vision_gpu,
        threads: live.vision_threads,
        max_tokens: live.vision_max_tokens,
        startup_timeout: Duration::from_secs(300),
    }
}

fn check_paths(file: &FileConfig) -> Result<(), String> {
    let argv = file.engine_argv();
    let path_flags = [
        "--pack",
        "--native",
        "--native-dense-gguf",
        "--ple-gguf",
        "--expert-profile",
        "--draft-model",
        "--mtp-draft-vocab",
        "--model",
    ];
    for flag in path_flags {
        if let Some(i) = argv.iter().position(|a| a == flag) {
            if let Some(value) = argv.get(i + 1) {
                if !Path::new(value).exists() {
                    return Err(format!("{flag} 指向的文件不存在: {value}"));
                }
            }
        }
    }
    if let Some(exe) = file.engine_exe() {
        if !exe.is_file() {
            return Err(format!("引擎程序不存在: {}", exe.display()));
        }
    }
    if file.vision.enabled {
        if let Some(mmproj) = file.vision_mmproj() {
            if !mmproj.is_file() {
                return Err(format!("视觉编码器权重不存在: {}", mmproj.display()));
            }
        }
    }
    Ok(())
}

/// The last `lines` lines of the engine log.  Only the tail 256 KB is read, off the async
/// executor: a log that grew to gigabytes must not stall the HTTP runtime or the page.
pub async fn log_tail(state: &Arc<AppState>, lines: usize) -> Vec<String> {
    let Some(path) = state.engine.log_path() else {
        return Vec::new();
    };
    let lines = lines.clamp(1, 500);
    tokio::task::spawn_blocking(move || read_tail(&path, lines))
        .await
        .unwrap_or_default()
}

fn read_tail(path: &Path, lines: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(TAIL);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut all: Vec<&str> = text.lines().collect();
    if start > 0 && !all.is_empty() {
        all.remove(0); // the first line is probably cut in half
    }
    let skip = all.len().saturating_sub(lines);
    all[skip..].iter().map(|s| s.to_string()).collect()
}

/// The changed lines only: the common prefix and suffix are dropped first, so inserting one line
/// does not mark every later line as replaced.
fn diff_of(before: &str, after: &str) -> Vec<Value> {
    let old: Vec<&str> = before.lines().collect();
    let new: Vec<&str> = after.lines().collect();
    let mut pre = 0;
    while pre < old.len() && pre < new.len() && old[pre] == new[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < old.len() - pre && suf < new.len() - pre && old[old.len() - 1 - suf] == new[new.len() - 1 - suf] {
        suf += 1;
    }
    let mut out = Vec::new();
    for (i, line) in old[pre..old.len() - suf].iter().enumerate() {
        out.push(json!({"kind": "del", "line": pre + i + 1, "text": line}));
    }
    for (i, line) in new[pre..new.len() - suf].iter().enumerate() {
        out.push(json!({"kind": "add", "line": pre + i + 1, "text": line}));
    }
    out
}

fn changes_summary(changes: &[Change]) -> String {
    changes
        .iter()
        .map(|c| format!("{}={}", c.path(), c.display_value()))
        .collect::<Vec<_>>()
        .join(", ")
}

async fn gated_start(state: &Arc<AppState>) -> Result<(), String> {
    let state = Arc::clone(state);
    tokio::time::timeout(Duration::from_secs(300), async move {
        state.engine.load().await.map_err(|e| e.to_string())?;
        state.engine.smoke().await.map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "引擎启动健康检查超时（300 秒）".to_string())?
}

/// `unload` waits for the inner lock, which a long generation may hold: bound the wait so a
/// tuning tool cannot sit silent for ten minutes.
async fn stop_engine(state: &Arc<AppState>) -> Result<(), String> {
    tokio::time::timeout(Duration::from_secs(60), state.engine.unload())
        .await
        .map_err(|_| "引擎停止超时（60 秒），可能仍在结束一次长生成".to_string())
}

/// Test hooks (`simulate_failure`/`simulate_rollback_failure`) are only read when this is set;
/// otherwise any local client could park the engine for ten minutes through the real endpoint.
fn test_hooks_enabled() -> bool {
    std::env::var("STRATA_AGENT_TEST_HOOKS").map(|v| v == "1").unwrap_or(false)
}

/// Write `text` beside `path`, then rename it over the old file: a crash leaves either the old
/// file or the new one, never half of each.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let temp = path.with_extension("agent-tmp");
    {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&temp, path)
}

fn backup_dir_of(path: &Path) -> PathBuf {
    path.parent().unwrap_or_else(|| Path::new(".")).join(".agent-backups")
}

fn backup_stamp() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Newest first by name (the name holds milliseconds, so lexical order is chronological).
fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "bak"))
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn prune_backups(dir: &Path, keep: usize) {
    let files = backups(dir);
    let excess = files.len().saturating_sub(keep);
    for path in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Publishes `stopping`/`starting`/`rolling_back` for `/api/agent/last_report` while the engine is
/// not serving, and clears `restarting` when the operation ends — including on panic or cancel.
struct PhaseGuard {
    state: Arc<AppState>,
    extra: Value,
}

impl PhaseGuard {
    fn new(state: &Arc<AppState>, phase: &str, extra: Value) -> Self {
        let guard = Self {
            state: Arc::clone(state),
            extra,
        };
        guard.set_phase(phase);
        guard
    }

    fn set_phase(&self, phase: &str) {
        self.state.set_agent_phase(phase, self.extra.clone());
    }
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        self.state.set_restarting(false);
    }
}

fn vision_differs(a: &Live, b: &Live) -> bool {
    a.vision_enabled != b.vision_enabled
        || a.vision_gpu != b.vision_gpu
        || a.vision_threads != b.vision_threads
        || a.mmproj != b.mmproj
        || a.vision_exe != b.vision_exe
}

fn apply_vision(state: &Arc<AppState>, live: &Live) {
    if live.vision_enabled && live.mmproj.is_some() && live.vision_exe.is_some() {
        state.set_vision(Some(Arc::new(VisionService::new(vision_config_of(live)))));
    } else {
        state.set_vision(None);
    }
}

/// Put the previous supervisor, live view and vision service back and start the engine with them.
/// The configuration file is not touched: it only changes after a healthy start.
async fn restore_runtime(
    state: &Arc<AppState>,
    old_cfg: EngineConfig,
    old_parallel: u32,
    old_live: Live,
    old_vision: Option<Arc<VisionService>>,
    phase: &PhaseGuard,
    simulate_failure: bool,
) -> Result<(), String> {
    phase.set_phase("rolling_back");
    state.engine.reconfigure(old_cfg, old_parallel);
    state.set_live(old_live);
    state.set_vision(old_vision);
    if let Err(e) = stop_engine(state).await {
        tracing::warn!(%e, "tuning tool: the engine did not stop before the rollback");
    }
    if simulate_failure {
        return Err("simulated rollback failure (test hook)".into());
    }
    gated_start(state).await
}

/// Apply `changes`, restart the engine and roll back to the previous configuration when the new
/// one does not come up healthy.  The file is written only after the health gate passes, so a
/// crash at any point leaves the disk on a configuration that once started.
pub async fn apply(state: &Arc<AppState>, changes: Vec<Change>, expected_hash: Option<&str>) -> Value {
    apply_with_hooks(state, changes, expected_hash, false, false).await
}

pub async fn apply_with_hooks(
    state: &Arc<AppState>,
    changes: Vec<Change>,
    expected_hash: Option<&str>,
    simulate_failure: bool,
    simulate_rollback_failure: bool,
) -> Value {
    let started = Instant::now();
    let path = match config_path(state) {
        Ok(p) => p,
        Err(e) => return json!({"ok": false, "code": "no_config", "error": e}),
    };
    let original = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "code": "io", "error": format!("读取配置失败: {e}")}),
    };
    let current_hash = hash_text(&original);
    if stale_hash(expected_hash, &current_hash) {
        return json!({
            "ok": false,
            "code": "stale_config",
            "error": format!("配置文件已被改动（期望 hash {}，当前 {current_hash}）；请重新读取后再修改", expected_hash.unwrap_or_default()),
            "current_hash": current_hash,
        });
    }
    let patched = match patch_toml(&original, &changes) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    let old_file = match load_file_config(&original, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    let new_file = match load_file_config(&patched, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    // Compare the effective values, not the text: a trailing-newline difference must not restart.
    if current_values(&old_file) == current_values(&new_file) {
        return json!({
            "ok": true, "applied": false, "unchanged": true, "phase": "done", "restarting": false,
            "changes": changes_summary(&changes),
            "note": "修改后的配置与当前一致，未重启",
        });
    }
    if let Err(e) = check_paths(&new_file) {
        return json!({"ok": false, "code": "invalid_config", "error": e});
    }

    let (simulate_failure, simulate_rollback_failure) = if test_hooks_enabled() {
        (simulate_failure, simulate_rollback_failure)
    } else {
        (false, false)
    };
    let last_good = path.with_extension("last-good");
    let backup_dir = backup_dir_of(&path);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("strata.toml").to_string();
    let diff = diff_of(&original, &patched);
    let summary = changes_summary(&changes);

    let old_live = state.live();
    let old_vision = state.vision_snapshot();
    let old_cfg = state.engine.current_cfg();
    let old_parallel = state.engine.parallel();
    let new_live = live_of(state, &new_file);
    let vision_changed = vision_differs(&new_live, &old_live);

    let phase = PhaseGuard::new(
        state,
        "stopping",
        json!({
            "changes": summary.clone(),
            "diff": diff,
            "config_path": path.display().to_string(),
            "ms": started.elapsed().as_millis() as u64,
        }),
    );
    // From here on the running engine is the new configuration; the file still holds the old one.
    state.engine.reconfigure(engine_config_of(state, &new_file), parallel_of(&new_file));
    state.set_live(new_live.clone());
    if vision_changed {
        apply_vision(state, &new_live);
    }
    let outcome = match stop_engine(state).await {
        Err(e) => Err(e),
        Ok(()) => {
            phase.set_phase("starting");
            if simulate_failure {
                Err("simulated startup failure (test hook)".to_string())
            } else {
                gated_start(state).await
            }
        }
    };

    let mut ok = outcome.is_ok();
    let mut error = outcome.err();
    let mut backup: Option<PathBuf> = None;
    if ok {
        // Healthy: keep the old file as a backup, write the new one atomically, then update last-good.
        let saved = std::fs::create_dir_all(&backup_dir)
            .map_err(|e| format!("创建备份目录失败: {e}"))
            .and_then(|_| {
                let candidate = backup_dir.join(format!("{file_name}.{}.bak", backup_stamp()));
                write_atomic(&candidate, &original).map(|_| candidate).map_err(|e| format!("备份配置失败: {e}"))
            })
            .and_then(|candidate| match write_atomic(&path, &patched) {
                Ok(()) => Ok(candidate),
                Err(e) => {
                    let _ = std::fs::remove_file(&candidate);
                    Err(format!("写入配置失败: {e}"))
                }
            });
        match saved {
            Ok(candidate) => {
                backup = Some(candidate);
                prune_backups(&backup_dir, 20);
                if let Err(e) = write_atomic(&last_good, &patched) {
                    tracing::warn!(%e, "tuning tool: could not update the last-good config");
                }
            }
            Err(e) => {
                ok = false;
                error = Some(e);
            }
        }
    }

    let disk_hash = hash_text(if ok { &patched } else { &original });
    let mut report = json!({
        "ok": ok,
        "applied": ok,
        "rolled_back": false,
        "fatal": false,
        "phase": "done",
        "restarting": false,
        "changes": summary,
        "diff": diff_of(&original, &patched),
        "config_path": path.display().to_string(),
        "backup": backup.as_ref().map(|b| b.display().to_string()),
        "hash": disk_hash,
        "ms": started.elapsed().as_millis() as u64,
    });
    if !ok {
        let log = log_tail(state, 40).await;
        let rollback = restore_runtime(
            state,
            old_cfg,
            old_parallel,
            old_live,
            old_vision,
            &phase,
            simulate_rollback_failure,
        )
        .await;
        report["ok"] = json!(false);
        report["applied"] = json!(false);
        report["error"] = json!(error);
        report["engine_log"] = json!(log);
        report["rolled_back"] = json!(rollback.is_ok());
        report["fatal"] = json!(rollback.is_err());
        report["disk"] = json!("unchanged");
        if let Err(e) = rollback {
            report["rollback_error"] = json!(e);
        }
        report["ms"] = json!(started.elapsed().as_millis() as u64);
    } else {
        report["engine"] = json!({
            "state": format!("{:?}", state.engine.state()),
            "parallel": state.engine.parallel(),
            "ctx": state.ctx(),
            "info": state.engine.info(),
        });
    }
    report
}

/// Restart the engine, re-reading the config file first (so an externally repaired file takes
/// effect).  The file is not rolled back on failure: the running supervisor keeps its config.
pub async fn restart(state: &Arc<AppState>) -> Value {
    let started = Instant::now();
    if let Ok((path, _, file)) = read_config(state) {
        if let Err(e) = check_paths(&file) {
            return json!({"ok": false, "restarted": false, "phase": "done", "restarting": false, "error": e});
        }
        state.engine.reconfigure(engine_config_of(state, &file), parallel_of(&file));
        let live = live_of(state, &file);
        let changed = vision_differs(&live, &state.live());
        state.set_live(live.clone());
        if changed {
            apply_vision(state, &live);
        }
        let _ = path;
    }
    let phase = PhaseGuard::new(state, "stopping", json!({"ms": 0}));
    let outcome = match stop_engine(state).await {
        Err(e) => Err(e),
        Ok(()) => {
            phase.set_phase("starting");
            gated_start(state).await
        }
    };
    let engine_log = if outcome.is_err() {
        json!(log_tail(state, 40).await)
    } else {
        json!([])
    };
    json!({
        "ok": outcome.is_ok(),
        "restarted": outcome.is_ok(),
        "phase": "done",
        "restarting": false,
        "error": outcome.as_ref().err(),
        "engine_log": engine_log,
        "ms": started.elapsed().as_millis() as u64,
    })
}

/// Restore the configuration from before the last apply (the newest backup, falling back to
/// last-good) and restart with it.  The file is written only after the restored configuration
/// started, so a failed rollback leaves the disk as it was.
pub async fn rollback(state: &Arc<AppState>) -> Value {
    let started = Instant::now();
    let path = match config_path(state) {
        Ok(p) => p,
        Err(e) => return json!({"ok": false, "code": "no_config", "error": e}),
    };
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    let restore_from = backups(&backup_dir_of(&path))
        .pop()
        .unwrap_or_else(|| path.with_extension("last-good"));
    let text = match std::fs::read_to_string(&restore_from) {
        Ok(t) => t,
        Err(_) => {
            return json!({"ok": false, "code": "no_backup", "error": "没有可回退的配置（备份与 last-good 都不存在）"});
        }
    };
    if current.trim_end() == text.trim_end() {
        return json!({
            "ok": true, "unchanged": true, "phase": "done", "restarting": false,
            "note": "当前配置与上次一致，无需回退",
        });
    }
    let file = match load_file_config(&text, &path) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "code": "invalid_config", "error": e}),
    };
    if let Err(e) = check_paths(&file) {
        return json!({"ok": false, "code": "invalid_config", "error": e});
    }

    let old_live = state.live();
    let old_vision = state.vision_snapshot();
    let old_cfg = state.engine.current_cfg();
    let old_parallel = state.engine.parallel();
    let live = live_of(state, &file);
    let vision_changed = vision_differs(&live, &old_live);

    let phase = PhaseGuard::new(
        state,
        "rolling_back",
        json!({"restored": restore_from.display().to_string(), "ms": 0}),
    );
    state.engine.reconfigure(engine_config_of(state, &file), parallel_of(&file));
    state.set_live(live.clone());
    if vision_changed {
        apply_vision(state, &live);
    }
    let outcome = match stop_engine(state).await {
        Err(e) => Err(e),
        Ok(()) => {
            phase.set_phase("starting");
            gated_start(state).await
        }
    };
    let mut report = json!({
        "ok": outcome.is_ok(),
        "rolled_back": outcome.is_ok(),
        "fatal": false,
        "phase": "done",
        "restarting": false,
        "restored": restore_from.display().to_string(),
        "ms": started.elapsed().as_millis() as u64,
    });
    if outcome.is_ok() {
        // The restored configuration started and is now the file on disk.
        if let Err(e) = write_atomic(&path, &text) {
            report["ok"] = json!(false);
            report["error"] = json!(format!("恢复配置失败: {e}"));
        } else if let Err(e) = write_atomic(&path.with_extension("last-good"), &text) {
            tracing::warn!(%e, "tuning tool: could not update the last-good config");
        }
        report["hash"] = json!(hash_text(&text));
    } else {
        let err = outcome.err();
        let log = log_tail(state, 40).await;
        let restore = restore_runtime(state, old_cfg, old_parallel, old_live, old_vision, &phase, false).await;
        report["ok"] = json!(false);
        report["rolled_back"] = json!(false);
        report["error"] = json!(err);
        report["engine_log"] = json!(log);
        report["fatal"] = json!(restore.is_err());
        if let Err(e) = restore {
            report["rollback_error"] = json!(e);
        }
        report["ms"] = json!(started.elapsed().as_millis() as u64);
    }
    report
}

// ---------------------------------------------------------------------------
// Read-only tools
// ---------------------------------------------------------------------------

pub fn current_values(file: &FileConfig) -> BTreeMap<String, toml::Value> {
    let mut out = BTreeMap::new();
    for e in SCHEMA {
        let value = match e.section {
            "engine" => match e.key.strip_prefix("env.") {
                Some(env_key) => file.engine.env.get(env_key).map(|v| toml::Value::String(v.clone())),
                None => file.engine.args.get(e.key).cloned(),
            },
            "vision" => match e.key {
                "enabled" => Some(toml::Value::Boolean(file.vision.enabled)),
                "gpu" => Some(toml::Value::Boolean(file.vision.gpu)),
                "threads" => Some(toml::Value::Integer(file.vision.threads as i64)),
                "max_tokens" => Some(toml::Value::Integer(file.vision.max_tokens as i64)),
                _ => None,
            },
            _ => None,
        };
        if let Some(v) = value {
            out.insert(format!("{}.{}", e.section, e.key), v);
        }
    }
    out
}

pub fn read_config(state: &Arc<AppState>) -> Result<(String, String, FileConfig), String> {
    let path = config_path(state)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取配置失败: {e}"))?;
    let file = load_file_config(&text, &path)?;
    Ok((path.display().to_string(), text, file))
}

/// Full schema, or the entries matching a case-insensitive substring of `q` in path / brief / zh.
pub fn schema_report(state: &Arc<AppState>, query: Option<&str>) -> Value {
    let values = read_config(state).map(|(_, _, f)| current_values(&f)).unwrap_or_default();
    let q = query.map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase);
    let entries: Vec<Value> = SCHEMA
        .iter()
        .filter(|e| {
            q.as_ref().is_none_or(|q| {
                let path = format!("{}.{}", e.section, e.key).to_lowercase();
                path.contains(q.as_str()) || e.brief.to_lowercase().contains(q.as_str()) || e.zh.to_lowercase().contains(q.as_str())
            })
        })
        .map(|e| {
            let current = values.get(&format!("{}.{}", e.section, e.key));
            schema_value_json(e, current)
        })
        .collect();
    json!({
        "entries": entries,
        "query": query.map(str::trim).filter(|s| !s.is_empty()),
        "total": SCHEMA.len(),
        "config_path": state.settings.config_path,
    })
}

pub fn preview(state: &Arc<AppState>, changes: &[Change]) -> Value {
    let (path, original, _) = match read_config(state) {
        Ok(v) => v,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let patched = match patch_toml(&original, changes) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let file = match load_file_config(&patched, Path::new(&path)) {
        Ok(f) => f,
        Err(e) => return json!({"ok": false, "error": e}),
    };
    let paths_ok = check_paths(&file).err();
    json!({
        "ok": paths_ok.is_none(),
        "error": paths_ok,
        "changes": changes_summary(changes),
        "diff": diff_of(&original, &patched),
        "restart_required": true,
        "config_path": path,
        "base_hash": hash_text(&original),
        "parallel": parallel_of(&file),
        "ctx": live_of(state, &file).ctx,
        "engine_argv": file.engine_argv(),
        "note": "preview 不写文件、不重启；apply 才会执行",
    })
}

// ---------------------------------------------------------------------------
// Benchmark
// ---------------------------------------------------------------------------

pub async fn benchmark(state: &Arc<AppState>, prompt: Option<&str>, max_output_tokens: u32, runs: u32) -> Value {
    let prompt = prompt.unwrap_or("用 Python 写一个快速排序函数，并解释它的平均复杂度。");
    let max_output_tokens = max_output_tokens.clamp(1, 1024);
    let runs = runs.clamp(1, 5);
    let headers = bench_headers(state);

    // One short request first: the engine's first generation after a start is cold, and counting
    // it would make every "before"/"after" comparison depend on whether the engine happened to be
    // warm.  It is reported but not averaged.
    let warmup_tokens = 16.min(max_output_tokens);
    let warmup = match run_one(state, &headers, prompt, warmup_tokens).await {
        Ok(run) => json!({"ok": true, "max_output_tokens": warmup_tokens, "wall_s": run["wall_s"], "record": run["record"]}),
        Err(e) => json!({"ok": false, "max_output_tokens": warmup_tokens, "error": e}),
    };

    let mut results = Vec::new();
    let mut failed_run: Option<Value> = None;
    for i in 0..runs {
        match run_one(state, &headers, prompt, max_output_tokens).await {
            Ok(mut run) => {
                run["run"] = json!(i + 1);
                results.push(run);
            }
            Err(e) => {
                // Keep what already ran: it is still the best evidence of the configuration's speed.
                failed_run = Some(json!({"run": i + 1, "error": e}));
                break;
            }
        }
    }
    let rates: Vec<f64> = results
        .iter()
        .filter_map(|r| r.get("record").and_then(|rec| rec.get("decode_tok_s")).and_then(|v| v.as_f64()))
        .collect();
    let mean = if rates.is_empty() { 0.0 } else { rates.iter().sum::<f64>() / rates.len() as f64 };
    let error = failed_run.as_ref().and_then(|f| f.get("error")).cloned();
    json!({
        "ok": failed_run.is_none() && !results.is_empty(),
        "error": error,
        "prompt": prompt,
        "max_output_tokens": max_output_tokens,
        "warmup": warmup,
        "runs": results,
        "failed_run": failed_run,
        "mean_decode_tok_s": mean,
        "note": "reasoning_effort=off；第 1 次为预热、不计入均值；同一配置下多次结果取均值，用于调参前后对比",
    })
}

fn bench_headers(state: &AppState) -> axum::http::HeaderMap {
    let mut headers = axum::http::HeaderMap::new();
    if let Some(key) = state.settings.api_keys.first() {
        if let Ok(value) = axum::http::HeaderValue::from_str(&format!("Bearer {key}")) {
            headers.insert(axum::http::header::AUTHORIZATION, value);
        }
    }
    headers
}

/// One benchmark generation through the real chat path (same validation, tokenizer and request
/// log), then the request record the log holds for it.
async fn run_one(state: &Arc<AppState>, headers: &axum::http::HeaderMap, prompt: &str, max_tokens: u32) -> Result<Value, String> {
    let body = json!({
        "model": state.settings.model_name,
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0.7,
        "stream": false,
        "reasoning_effort": "off",
    });
    let request: crate::api::ChatRequest =
        serde_json::from_value(body).map_err(|e| format!("构造 benchmark 请求失败: {e}"))?;
    let started = Instant::now();
    let response = crate::routes::run_chat_for_agent(Arc::clone(state), request, headers.clone()).await;
    let wall = started.elapsed().as_secs_f64();
    let (parts, response_body) = response.into_parts();
    let bytes = axum::body::to_bytes(response_body, 64 * 1024 * 1024)
        .await
        .map_err(|e| format!("读取响应失败: {e}"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| format!("解析响应失败: {e}"))?;
    if !parts.status.is_success() {
        return Err(format!("benchmark 请求失败: {value}"));
    }
    let id = value.get("id").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let record = poll_record(state, &id).await;
    Ok(json!({
        "wall_s": wall,
        "id": id,
        "usage": value.get("usage"),
        "record": record,
    }))
}

/// The record is written just after the `DONE` the HTTP response already carried, so the lookup
/// waits up to one second instead of reporting `record: null` for a healthy run.
async fn poll_record(state: &Arc<AppState>, id: &str) -> Option<Value> {
    for _ in 0..20 {
        {
            let log = state.requests.lock().await;
            if let Some(r) = log.iter().find(|r| !id.is_empty() && r.id == id) {
                return Some(json!({
                    "prompt_ms": r.prompt_ms,
                    "decode_ms": r.decode_ms,
                    "decode_tok_s": r.tok_s,
                    "reused": r.cached_tokens,
                    "finish": r.finish,
                }));
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"# header comment
[server]
port = 8080

[engine]
spec = 8   # the draft window
kv = "int8"
expert_cache = "auto"

[vision]
enabled = true
"#;

    #[test]
    fn patch_replaces_values_and_keeps_comments() {
        let changes = parse_changes(&serde_json::from_value(json!({"engine.spec": 6, "engine.kv": "fp16"})).unwrap()).unwrap();
        let out = patch_toml(SAMPLE, &changes).unwrap();
        assert!(out.contains("spec = 6 # the draft window") || out.contains("spec = 6  # the draft window"), "{out}");
        assert!(out.contains("kv = \"fp16\""), "{out}");
        assert!(out.contains("# header comment"), "{out}");
        assert!(out.contains("expert_cache = \"auto\""), "{out}");
        assert!(out.contains("[vision]"), "{out}");
    }

    #[test]
    fn patch_inserts_missing_keys_and_sections() {
        let changes = parse_changes(&serde_json::from_value(json!({"engine.draft_conf": 0.5, "vision.threads": 4})).unwrap()).unwrap();
        let out = patch_toml(SAMPLE, &changes).unwrap();
        assert!(out.contains("draft_conf = 0.5"), "{out}");
        assert!(out.contains("threads = 4"), "{out}");
        let file: FileConfig = toml::from_str(&out).unwrap();
        assert_eq!(file.engine.args["draft_conf"], toml::Value::Float(0.5));
        assert_eq!(file.vision.threads, 4);
    }

    #[test]
    fn patch_appends_a_missing_section() {
        let changes = vec![Change {
            section: "vision".into(),
            key: "gpu".into(),
            value: toml::Value::Boolean(true),
        }];
        let out = patch_toml("[engine]\nspec = 8\n", &changes).unwrap();
        assert!(out.contains("[vision]"), "{out}");
        assert!(out.contains("gpu = true"), "{out}");
    }

    #[test]
    fn validation_rejects_unknown_and_out_of_range() {
        assert!(parse_changes(&serde_json::from_value(json!({"server.port": 9000})).unwrap()).is_err());
        assert!(parse_changes(&serde_json::from_value(json!({"engine.spec": 1})).unwrap()).is_err());
        assert!(parse_changes(&serde_json::from_value(json!({"engine.kv": "int4"})).unwrap()).is_err());
        assert!(parse_changes(&serde_json::from_value(json!({"engine.parallel": 2, "engine.expert_cache": "auto"})).unwrap()).is_ok());
    }

    #[test]
    fn trailing_comment_ignores_hashes_in_strings() {
        assert_eq!(trailing_comment("kv = \"int8\" # comment"), "# comment");
        assert_eq!(trailing_comment("name = \"a#b\""), "");
        assert_eq!(trailing_comment("spec = 8"), "");
    }

    #[test]
    fn parallel_reads_batch_flag() {
        let file: FileConfig = toml::from_str("[engine]\nparallel = 2\n").unwrap();
        assert_eq!(parallel_of(&file), 2);
        let file: FileConfig = toml::from_str("[engine]\nspec = 8\n").unwrap();
        assert_eq!(parallel_of(&file), 1);
    }

    #[test]
    fn changes_array_is_the_generated_shape() {
        let changes = json!([
            {"path": "engine.spec", "value": 6},
            {"path": "engine.kv", "value": "fp16"},
            {"path": "engine.expert_cache", "value": "auto"},
        ]);
        let parsed = parse_change_list(&changes).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].path(), "engine.expert_cache");
        assert_eq!(parsed[1].value, toml::Value::String("fp16".into()));
    }

    #[test]
    fn changes_accept_a_map_and_a_double_encoded_string() {
        let from_map = parse_change_list(&json!({"engine.spec": 6})).unwrap();
        assert_eq!(from_map[0].path(), "engine.spec");
        let from_string = parse_change_list(&json!("{\"engine.spec\": 7}")).unwrap();
        assert_eq!(from_string[0].value, toml::Value::Integer(7));
        let from_array_string = parse_change_list(&json!("[{\"path\": \"vision.threads\", \"value\": 4}]")).unwrap();
        assert_eq!(from_array_string[0].value, toml::Value::Integer(4));
        // The array item without its array (a small model's usual slip).
        let unwrapped = parse_change_list(&json!({"path": "engine.spec", "value": 5})).unwrap();
        assert_eq!(unwrapped[0].value, toml::Value::Integer(5));
    }

    #[test]
    fn parse_request_prefers_changes_and_falls_back_to_set() {
        let set: Map<String, Value> = serde_json::from_value(json!({"engine.spec": 6})).unwrap();
        let changes = json!([{"path": "engine.spec", "value": 9}]);
        let parsed = parse_request(Some(&changes), Some(&set)).unwrap();
        assert_eq!(parsed[0].value, toml::Value::Integer(9));
        let parsed = parse_request(None, Some(&set)).unwrap();
        assert_eq!(parsed[0].value, toml::Value::Integer(6));
        assert!(parse_request(None, None).is_err());
    }

    #[test]
    fn validation_messages_name_the_expectation_and_the_value() {
        let err = parse_change_list(&json!([{"path": "engine.spec", "value": 1}])).unwrap_err();
        assert!(err.contains("engine.spec") && err.contains("期望 整数 2..=16") && err.contains("收到 1"), "{err}");
        assert!(err.contains("get_config_schema"), "{err}");
        let err = parse_change_list(&json!([{"path": "engine.kv", "value": "int4"}])).unwrap_err();
        assert!(err.contains("\"int8\"|\"fp16\""), "{err}");
        let err = parse_change_list(&json!([{"path": "engine.spec"}])).unwrap_err();
        assert!(err.contains("缺少 value"), "{err}");
    }

    #[test]
    fn patch_recognises_a_commented_section_header() {
        let sample = "[engine] # the engine\nspec = 8\n[vision] # pictures\nthreads = 8\n";
        let changes = parse_change_list(&json!([{"path": "engine.kv", "value": "fp16"}])).unwrap();
        let out = patch_toml(sample, &changes).unwrap();
        let file: FileConfig = toml::from_str(&out).unwrap();
        assert_eq!(file.engine.args["kv"], toml::Value::String("fp16".into()));
        assert_eq!(file.vision.threads, 8);
        assert!(!out.contains("[engine]\n[engine]"), "{out}");
    }

    #[test]
    fn diff_reports_only_the_changed_lines() {
        let before = "a = 1\nb = 2\nc = 3\n";
        let after = "a = 1\nb = 9\nc = 3\n";
        let diff = diff_of(before, after);
        assert_eq!(diff.len(), 2, "{diff:?}");
        assert_eq!(diff[0]["kind"], "del");
        assert_eq!(diff[1]["kind"], "add");
        assert_eq!(diff[0]["line"], 2);
    }

    #[test]
    fn identical_texts_diff_to_nothing() {
        assert!(diff_of("a = 1\n", "a = 1\n").is_empty());
    }

    #[test]
    fn schema_json_uses_json_schema_keywords_and_typed_defaults() {
        let spec = schema_value_json(&entry("engine", "spec").unwrap(), None);
        assert_eq!(spec["kind"]["minimum"], 2);
        assert_eq!(spec["kind"]["maximum"], 16);
        assert!(spec["kind"].get("min").is_none());
        assert_eq!(spec["default"], 8);
        assert_eq!(spec["brief"].as_str().is_some(), true);

        let cache = schema_value_json(&entry("engine", "expert_cache").unwrap(), None);
        assert_eq!(cache["kind"]["anyOf"][0]["type"], "integer");
        assert_eq!(cache["kind"]["anyOf"][1]["enum"][0], "auto");
        assert_eq!(cache["default"], "auto");

        let vision = schema_value_json(&entry("engine", "vision").unwrap(), None);
        assert_eq!(vision["default"], true);

        let draft = schema_value_json(&entry("engine", "draft_conf").unwrap(), None);
        assert_eq!(draft["default"], 0.35);
    }

    #[test]
    fn stale_hash_is_detected() {
        let hash = hash_text("[engine]\nspec = 8\n");
        assert!(!stale_hash(None, &hash));
        assert!(!stale_hash(Some(&hash), &hash));
        assert!(stale_hash(Some("0000000000000000"), &hash));
    }

    #[test]
    fn old_backups_are_pruned() {
        let dir = std::env::temp_dir().join(format!("strata-agent-backups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..25 {
            std::fs::write(dir.join(format!("strata.toml.{i:013}.bak")), "x").unwrap();
        }
        prune_backups(&dir, 20);
        let kept = backups(&dir);
        assert_eq!(kept.len(), 20);
        assert!(kept.last().unwrap().to_string_lossy().ends_with("0000000000024.bak"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atomic_write_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("strata-agent-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("strata.toml");
        std::fs::write(&path, "old").unwrap();
        write_atomic(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert!(!path.with_extension("agent-tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn expanded_schema_is_unique_and_env_entries_are_string_enums() {
        let mut seen = std::collections::BTreeSet::new();
        for e in SCHEMA {
            let path = format!("{}.{}", e.section, e.key);
            assert!(seen.insert(path.clone()), "duplicate schema path {path}");
            if e.key.starts_with("env.") {
                assert!(matches!(e.kind, ValueKind::Enum(_)), "{path}: env values must stay TOML strings");
                let d = schema_default(e);
                assert!(d.is_string() || d.is_null(), "{path}: env default must serialize as string");
            }
        }
        for legacy in [
            "engine.spec", "engine.draft_conf", "engine.draft", "engine.parallel", "engine.kv",
            "engine.kv_resident", "engine.max_context", "engine.expert_cache", "engine.prefill",
            "engine.ple_io", "engine.vram_reserve_mib", "engine.conversation_cache_mib",
            "engine.prompt_cache", "engine.vision", "vision.enabled", "vision.gpu", "vision.threads",
        ] {
            assert!(seen.contains(legacy), "original whitelist key dropped: {legacy}");
        }
        assert!(seen.len() >= 60, "expected a comprehensive whitelist, got {}", seen.len());
    }

    #[test]
    fn env_and_new_keys_patch_into_toml_and_round_trip() {
        let text = "[engine]
spec = 8
pack = \"../pack\"

[vision]
threads = 8
";
        let changes = parse_change_list(&json!([
            {"path": "engine.env.STRATA_KQP_CUDA", "value": "1"},
            {"path": "engine.env.STRATA_DEFAULTS", "value": "026"},
            {"path": "engine.spec", "value": 6},
            {"path": "engine.kv_grow", "value": true},
            {"path": "vision.max_tokens", "value": 400}
        ])).unwrap();
        let patched = patch_toml(text, &changes).unwrap();
        let file: FileConfig = toml::from_str(&patched).unwrap();
        assert_eq!(file.engine.env.get("STRATA_KQP_CUDA").map(String::as_str), Some("1"));
        assert_eq!(file.engine.env.get("STRATA_DEFAULTS").map(String::as_str), Some("026"));
        assert!(!file.engine.args.keys().any(|k| k.starts_with("env")), "env keys leaked into engine args: {:?}", file.engine.args.keys().collect::<Vec<_>>());
        let argv = file.engine_argv();
        assert!(argv.windows(2).any(|w| w[0] == "--spec" && w[1] == "6"), "{argv:?}");
        assert!(argv.contains(&"--kv-grow".to_string()), "{argv:?}");
        assert_eq!(file.vision.max_tokens, 400);

        // Patching again must replace the dotted line in place and keep parsing.
        let again = patch_toml(&patched, &parse_change_list(&json!([{"path": "engine.env.STRATA_KQP_CUDA", "value": "0"}])).unwrap()).unwrap();
        let file2: FileConfig = toml::from_str(&again).unwrap();
        assert_eq!(file2.engine.env.get("STRATA_KQP_CUDA").map(String::as_str), Some("0"));
        assert_eq!(file2.engine.env.len(), 2);

        // current_values reflects env strings and vision.max_tokens.
        let cv = current_values(&file2);
        assert_eq!(cv.get("engine.env.STRATA_KQP_CUDA").and_then(|v| v.as_str()), Some("0"));
        assert_eq!(cv.get("vision.max_tokens").and_then(|v| v.as_integer()), Some(400));

        // Env values must be strings: an integer argument is rejected with a clear error.
        let bad = change_of("engine.env.STRATA_KQP_CUDA", &json!(1)).unwrap_err();
        assert!(bad.contains("字符串") || bad.contains("\"1\""), "{bad}");
        // Dangerous / out-of-whitelist keys stay rejected.
        assert!(change_of("engine.pack", &json!("/tmp/other")).is_err());
        assert!(change_of("engine.extra_args", &json!("--foo")).is_err());
        assert!(change_of("engine.kind", &json!("q4lite")).is_err());
    }
}
