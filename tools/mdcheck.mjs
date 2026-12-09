// Node harness for the page's Markdown renderer: it takes the Markdown section out of web/app.js and
// runs a few cases through it. Run from the project root: node tools/mdcheck.mjs
import fs from "node:fs";

const src = fs.readFileSync("web/app.js", "utf8");
const start = src.indexOf("// ------------------------------------------------------------------ Markdown");
const end = src.indexOf("// ------------------------------------------------------------------ Chat");
if (start < 0 || end < 0) { console.error("Markdown section not found"); process.exit(1); }
const section = src.slice(start, end);

const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"}[c]));
const tr = (k, e) => e;
const icon = (n) => `<svg class="st-icon"><use href="#i-${n}"/></svg>`;
globalThis.StrataPreview = {canPreview: () => false, kindOf: () => null};
const run = new Function("esc", "tr", "icon", `${section}
return {markdown, inline, blocks, hl};`);
const {markdown, inline, hl} = run(esc, tr, icon);

const cases = [
  ["# H1 标题", /<h1>H1 标题<\/h1>/],
  ["## H2", /<h2>H2<\/h2>/],
  ["###### H6", /<h6>H6<\/h6>/],
  ["正常段落\n第二行", /<p>正常段落<br>第二行<\/p>/],
  ["- 项目一\n  - 嵌套\n    - 更深", /<ul>.*<ul>.*<ul>/s],
  ["1. 一\n2. 二", /<ol>.*<li>一<\/li><li>二<\/li>/s],
  ["3. 从三开始", /<ol start="3">/],
  ["- [ ] 待办\n- [x] 已完成", /class="task"><input type="checkbox" disabled|class="task"><input type="checkbox" checked/],
  ["| a | b |\n|:--|--:|\n| 1 | 2 |", /<th>a<\/th><th class="al-right">b<\/th>.*<td>1<\/td><td class="al-right">2<\/td>/s],
  ["~~删除~~ 和 **粗** 与 *斜* 与 `code`", /<del>删除<\/del>.*<strong>粗<\/strong>.*<em>斜<\/em>.*<code class="inline">code<\/code>/s],
  ["[链接](https://example.com) 与 ![图](https://example.com/a.png)", /<a href="https:\/\/example.com".*<img src="https:\/\/example.com\/a.png"/s],
  ["看 https://example.com/x 这个地址", /<a href="https:\/\/example.com\/x"[^>]*>https:\/\/example.com\/x<\/a>/],
  ["\\*不是斜体\\*", /\*不是斜体\*/],
  ["> 引用\n> 第二行", /<blockquote><p>引用<br>第二行<\/p><\/blockquote>/],
  ["---", /<hr>/],
  ["```python\n# 注释\nprint('hi')\n```", /<span class="tk-c"># 注释<\/span>[\s\S]*<span class="tk-f">print<\/span>\(<span class="tk-s">&#39;hi&#39;<\/span>\)/],
  ["```\n无语言\n```", /<pre><code>无语言/],
  ["~~~js\nlet x = 1;\n~~~", /<span class="tk-k">let<\/span>/],
  ["<b>原始 HTML</b> 应被转义", /&lt;b&gt;原始 HTML&lt;\/b&gt;/],
  ["a & b < c", /a &amp; b &lt; c/],
];
let bad = 0;
for (const [input, re] of cases) {
  const html = markdown(input);
  if (!re.test(html)) { bad++; console.log("FAIL:", JSON.stringify(input), "\n  got:", html); }
}
// streaming: an unterminated fence keeps its text
const half = markdown("前文\n```python\nprint(1)");
if (!/print/.test(half) || !/前文/.test(half) || !/st-code/.test(half)) { bad++; console.log("FAIL streaming fence:", half); }
console.log(bad ? `${bad} case(s) failed` : `all ${cases.length + 1} markdown cases pass`);
process.exit(bad ? 1 : 0);
