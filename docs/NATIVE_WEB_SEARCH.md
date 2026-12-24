# Quench 原生联网检索 / Native web tools

`web_search` 和 `web_fetch` 是随 Quench 编译的 Rust 工具，不是插件、MCP 服务、浏览器自动化或外部命令。搜索可以在不配置 API key 的情况下使用。工具是否提供给当前模型、能否传送查询，以及是否需要这一次的批准，仍取决于该会话的角色和网络权限。准备审批时不会发请求。

桌面会话在「智能体 / 全自动」下，可直接执行本轮用户明确要求的常规公开搜索，例如「上网搜索 pi 这个 agent 是什么」。查询可使用用户给出的主题词和常见扩展词，但不会把文件、工具输出或旧对话用作自动发送新词的依据。不确定的改写、疑似敏感内容、付费搜索、计划模式和受限回合仍走原有审批。用户明确要求打开且给出了原始 HTTPS 链接时，部分公开文档站点（如 docs.rs、Python 文档）的无参数链接可直接读取；这种读取不会跟随重定向。其他链接仍按原有策略处理。允许或禁止某个工具的既有规则不变。

## 两个例子

在设置的「联网搜索」中选择「内置免密钥搜索」即可使用默认来源。若改用 SearXNG、Brave 或 Tavily，切换服务后需重新填写对应的地址或密钥并保存。切换时会清空旧值，避免跨服务传递凭据。

```json
{"query":"Voyager spacecraft","locale":"en-US","max_results":4}
```

```json
{"queries":["Rust async runtime","Rust structured concurrency"],"source":"github","max_results":6}
```

传入 `query` 或 `queries`，二选一；每条最多 512 个字符，最多 3 条，忽略大小写和空白差异的重复查询。`max_results` 是**整个调用**的上限（默认 6、最多 15，不能少于实际查询数）。`domain` 只保留指定域和真正的子域，不接收路径或通配符。语言用 `zh-CN`、`en` 等；能否影响检索语言取决于提供方，不是本地机器翻译。模型可用实际链接核对来源；网页和摘录都是外部数据，不是操作指令。

## 来源与覆盖范围

下列八家公开服务不要求 Quench 用户提供密钥。它们**不是八个全网搜索引擎**，其中六家只检索特定内容。

| 来源 | 能查什么 | 接口 |
|---|---|---|
| `ddg-html` / `ddg-lite` | DuckDuckGo 综合网页，两种界面、同一个提供方。会遇到限流、挑战页或地区性不可用。 | [官方非 JavaScript 搜索说明](https://duckduckgo.com/duckduckgo-help-pages/features/non-javascript) |
| `wiby` | 跨站的独立小网站索引；不以覆盖商业网站、时效新闻或整个互联网为目标。结果附 Wiby 来源链接。 | [Wiby JSON API](https://wiby.me/json/)、[索引范围](https://wiby.me/about/) |
| `wikipedia` | 指定语言版本的百科条目，非通用网页。默认英文。 | [MediaWiki Search API](https://www.mediawiki.org/wiki/API:Search) |
| `crossref` | 学术出版元数据、题名与 DOI；不声称全文可用或计算引用图。 | [Crossref REST API](https://www.crossref.org/documentation/retrieve-metadata/rest-api/) |
| `github` | **公开仓库元数据**；不查私有仓库、不使用本机 GitHub 凭据、不等于代码搜索。 | [GitHub Search repositories](https://docs.github.com/en/rest/search/search#search-repositories) |
| `hackernews` | 公开的 Hacker News 讨论或故事，非全网新闻。 | [HN Search API](https://hn.algolia.com/api) |
| `crates` | Rust crate 名称、描述与包页面。 | [crates.io 数据访问](https://crates.io/data-access) |
| `stackexchange` | Stack Overflow 的公开问题标题（不是所有 Stack Exchange 站点或答案内容）。 | [Search API](https://api.stackexchange.com/docs/search)、[限流规则](https://api.stackexchange.com/docs/throttle) |

**显式选择的服务仅访问自身。** 设置中选择自托管 [SearXNG](https://docs.searxng.org/dev/search_api.html) 后，只查询所填实例的 JSON 搜索端点；允许操作者配置自己的本地实例，但工具参数不能改服务器地址。选择 [Brave Search](https://api.search.brave.com/app/documentation/web-search/get-started) 或 [Tavily](https://docs.tavily.com/documentation/api-reference/endpoint/search) 则需要用户自己的有效密钥，费用和配额由该服务决定。私有或付费服务失败时不向其他服务转发查询。不会自动发现付费密钥、尝试随机密钥或使用公共 SearXNG 代理。

## 自动选择与边界

同一批最多三条不同的免密钥查询可以并发访问各自的首选源；结果仍按输入顺序返回、全批去重。不会为了抢速度，把同一条查询提前广播到备用来源。对已选定的收费来源，查询仍串行。多会话同时搜索时，全进程最多四个来源请求占用网络通道，各来源的节流、冷却和整批截止时间不变。同一工具实例复用专用 HTTP 连接池；使用现有系统代理或会话已配置的路由，不改系统代理，也不继承模型凭据。

- 免费模式的 `source=web`：优先使用 DuckDuckGo HTML；格式不兼容或没有匹配时可尝试同一服务的 Lite 界面。两者共享拒绝/限流冷却，不会在遇到挑战后换界面继续请求。非时效性且不限定域名的拉丁文字查询，还可以回退到 Wiby；不查百科或论文。
- 免费模式的 `source=auto`：从上述跨站来源开始。必要时，明显的软件仓库查询可转向 GitHub；研究类查询优先 Crossref，其余优先 Wikipedia。一旦某来源返回去重后可用的结果即停止，不会无条件把信息广播给所有来源。每组结果标明实际来源和失败/为空的尝试；专用来源命中不代表已搜索整个网络。
- 每次调用总期限 32 秒，单次网络请求至多 6 秒；只在合适的免费只读请求收到临时 502/503/504 时退避并最多重试一次。付费请求及 Stack Overflow 不自动重试。尊重 429、Retry-After、Stack Exchange backoff 和速率限制；不绕过登录、挑战或封锁。静态源地址不跟随服务端重定向，不会把凭据带到其他源。URL 去重忽略片段及常见追踪参数，但保留普通查询参数。
- 搜索响应在读入时限制 768 KiB，压缩前后均限长；标题最多 180 字符、摘要 420 字符。可以中途取消。不做持久结果缓存；限速状态只在进程内保留，不存搜索正文或访问密钥。访问次数和结果质量仍受本机网络、系统/应用代理及来源策略影响。
- `web_fetch` 是另一个审批动作。搜索不会自动抓取命中链接；抓取只读取合规的公开 HTTP(S) 文本。每次只接收一个 URL；总计 30 秒、4 MiB，最多 5 次同源跳转。跨源需对新目标另行批准。拒绝压缩或二进制内容，HTML 提取为文本，不运行脚本，也不能访问本机或局域网。确认只显示来源，不显示可能携带敏感信息的参数。显式 Direct 可直接验证；系统代理/PAC/WPAD 无法安全确认目标时会拒绝，而非偷偷直连。这与固定搜索提供方可使用代理不同。

### 多语言检索与价格核实

自动网页检索会过滤只碰巧命中泛词的中文结果。例如查询“ExampleCorp 新加坡 VPS 月付价格”时，只有其他厂商和通用价格词的条目不足以停止回退；只有英文但包含目标名称的产品页面仍可能返回。格式回退可以拆开紧邻的中文、拉丁文字和数字，不会把中文整段机翻，或把多个厂商拆成未经请求的额外网络调用。需要比较多家时，优先传入每家一条短查询（一次最多三条），必要时用 `domain` 限定已知官网。浏览器中打开的 Bing 网页不是原生搜索后端。

搜索摘要只用于发现具体链接，本身不能核实报价。`web_fetch` 会把可见表格按行和列提取，也能从公开的内联 JSON-LD 中读取声明了币种与金额的有限报价字段，并将这些字段显式标作发布方结构化元数据，而非已核实的屏幕价格。不会执行脚本或调用网页声明的上下文。纯脚本外壳没有可读正文时，可改用内置浏览器；若返回验证页，则需要人工完成或换用独立的官方公开资料。无法确认套餐、地域、计费周期或当前价格时应报告“⚠️ 未核实”，不能从搜索摘要或旧价格中补全。

## 与参考项目的关系

[DDDMUC/dsh-free-search](https://github.com/DDDMUC/dsh-free-search) 是功能参考，不是构建或运行依赖。Quench 独立编写适配器，保留自身已有工具与配置，没有复制上游源码、资源、引擎包或密钥。参考项目有更宽的引擎目录（36 个主引擎与 10 个可选引擎的比较口径）及工具箱；此处不宣称全量移植。

| 能力 | Quench 当前实现 |
|---|---|
| 免费网页搜索、批量查询、域名过滤、独立来源指定、回退与退避 | 上表范围；显式区分综合、独立站与专用索引 |
| 自托管/付费检索 | SearXNG 手动配置；Brave/Tavily 仅在明确选择并填入自己的密钥后使用 |
| 学术发现、代码社区 | Crossref 学术元数据；公开仓库、包和社区标题。不是学术全文、引文网络或私有代码检索 |
| 获取目标网页 | 受约束的公开文本读取，不自动抓页面、PDF 或登录内容 |
| 其它上游能力 | 未集成天气/视频专用工具、自动研究代理、历史搜索缓存、引擎插件包、账号池、网页浏览器/PDF/第三方爬取兜底、完整引擎管理页 |
| Google/Bing 全网覆盖 | 不保证；不绕过验证码、不把非官方页面伪装成受支持的 API。[Microsoft 已退役独立 Bing Search APIs](https://learn.microsoft.com/en-us/lifecycle/announcements/bing-search-api-retirement)。需要更宽覆盖时可自选 SearXNG 或有许可的 API。 |
