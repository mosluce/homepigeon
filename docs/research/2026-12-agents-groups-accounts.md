# 前期研究：更多 agent、多 agent 沙箱、LINE 群組、多個 LINE OA

查閱日期：2026-12-24。這是研究紀錄，不是規格，也還沒有任何實作。條款部分是我們對公開文件的解讀，不是法律意見。

標記方式：沒有標記的外部事實都附官方來源；「推論」是我們的判斷；「未確認」是查不到或還沒實測。這次沒有安裝或執行 Grok、Antigravity、Muse，能力描述都來自文件。

## 結論

| 想法 | 可行性 | 改動大小 | 最大的問題 |
|---|---|---|---|
| 多個 LINE OA | 可行 | 中 | 資料庫與設定都假設只有一個帳號 |
| 多 agent、各自沙箱 | 可行，沙箱強度依平台而異 | 中到大 | Windows 的隔離最弱；登入狀態要能在沙箱內使用 |
| 其他 agent | 可行，共用一個 ACP adapter | 中 | Grok 與 Muse 的訂閱條款還沒確認 |
| LINE 群組 | 技術可行 | 中 | 其他成員看得到輸出，也能影響 agent |

建議順序：

1. **多個 LINE OA，同時把「agent 設定檔」放進資料模型。** 兩者都要改同一批資料表，一起做只需遷移一次。
2. **每個 agent 設定檔有自己的工作目錄與沙箱。**
3. **通用 ACP adapter，先接 Antigravity（Gemini）**，再接 Grok。Muse 走它自己的協定，放最後。
4. **LINE 群組**，只有擁有者能觸發與核准。它依賴前面的沙箱，風險也最高。

## 1. 其他 agent

### 比較

| | Gemini | Grok Build | Muse Code |
|---|---|---|---|
| 指令 | `agy`（Antigravity CLI） | `grok` | `muse` |
| 程式介面 | [ACP：`agy acp`](https://antigravity.google/docs/cli/acp/) | [ACP：`grok agent stdio`](https://docs.grok.com/build/cli/headless-scripting.md) | [Muse Session Protocol](https://dev.meta.ai/resources/blog/muse-code-new-plans-and-features)，stdio，附 schema |
| 由外部程式核准權限 | [可以](https://antigravity.google/docs/ide/extensions/acp/) | ACP 有此機制，Grok 的實際行為未確認 | 可以，SDK 仍是 developer preview |
| 接續對話 | 可以 | headless 可以；ACP 未確認 | 可以 |
| 內建 shell 沙箱 | [預設開啟](https://antigravity.google/docs/sandbox/?tab=cli)，三平台 | [預設關閉](https://docs.grok.com/build/features/sandbox.md)，macOS 與 Linux | [預設開啟](https://dev.meta.ai/docs/muse-code/permissions)，三平台 |
| 用訂閱從我們的程式啟動 | **條款明文允許** | 未確認 | 未確認 |

### Gemini：接 Antigravity CLI，不接 Gemini CLI

- 自 2026-06-18 起，Gemini CLI 不再服務免費、Google AI Pro 與 Ultra 使用者，只剩企業授權與付費 API key（[Google 公告](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity-cli/)）。個人使用者要改用 Antigravity CLI。
- [Antigravity 條款](https://antigravity.google/terms)禁止把它的 OAuth token 拿到外部軟體使用、修改 runtime、當成 model proxy，或多人共用額度。
- 同一條款明文允許透過支援的介面執行未修改的程式，包括以第三方介面包裝（舉例就是 ACP）與 headless 模式。這正好符合我們「不碰憑證、不改 binary」的做法，是三者中條款最清楚的。

### Grok Build

- `grok agent stdio` 是官方文件列出的整合方式，使用本機已登入的狀態或 `XAI_API_KEY`。
- 權限預設可能是 Auto，由分類器自動放行部分操作（[說明](https://docs.grok.com/build/features/permissions.md)）。要讓擁有者在 LINE 上決定，須確認能為每次執行指定 Ask，而不去改使用者的設定。
- 內建沙箱預設關閉；子程序的網路限制在 macOS 上不生效。
- 未確認：xAI 的服務條款頁面擋下自動讀取，我們沒有讀到全文，需要人工查看訂閱能否由第三方程式驅動。

### Muse Code

- 不支援 ACP（未找到官方支援），要另寫一個 adapter。官方提供機器可讀的 schema，可用來產生 Rust 型別。
- `muse exec` 遇到核准時沒有人可以回答，只能事先放寬權限，所以不適合我們；要用 session protocol。
- [訂閱說明](https://dev.meta.ai/docs/muse-code/subscriptions)寫明：訂閱只能透過 Muse Code CLI 使用，且預設開啟 **Contributor mode**，內容會用於訓練 Meta 的模型。若支援 Muse，環境檢查應顯示目前狀態，並讓使用者選擇。
- 未確認：Meta Subscription Terms 對自動化與第三方介面的規定，全文尚未讀。

### 對程式的影響

- `crates/core` 的 `Agent` trait 已經是可替換的介面，`probe`、`run`、`resume`、`decide` 大致對得上 ACP 的初始化、送出訊息、恢復對話與 `session/request_permission`（推論）。
- 新增 `agent-acp` crate，以指令與參數區分 `agy acp` 和 `grok agent stdio`。Claude 保留現有 adapter：[ACP 名單](https://agentclientprotocol.com/get-started/agents)上的 Claude 是另一個以 Agent SDK 製作的 adapter，改用它等於放棄「直接執行未修改的 `claude`」。
- `CurrentAgent` 目前固定為 Claude，環境檢查與主控台文字也寫死 Claude Code，都要改成依 agent 顯示。
- 對話紀錄不能跨 agent 接續。切換 agent 就要開新對話。

## 2. 多 agent，各自的沙箱

### 「agent 設定檔」的內容（建議）

名稱、agent 種類、工作目錄、沙箱等級，以及對應的 LINE 帳號。每個設定檔有自己的對話紀錄。

選擇 agent 的方式有兩種：一個 OA 對應一個 agent，或在同一個 OA 內用 `/agent 名稱` 切換。建議先做前者：在 LINE 裡看得出正在跟誰說話，不容易把指令送錯對象。

### 沙箱的選項

| 作法 | 隔離範圍 | 平台 | 評估 |
|---|---|---|---|
| 只分工作目錄 | 沒有真正的隔離 | 全部 | 不能稱為沙箱 |
| agent 內建沙箱 | 主要是 shell 指令 | 依 agent 而定 | 容易，但有缺口 |
| [sandbox-runtime](https://github.com/anthropics/sandbox-runtime)（`srt`） | 整個 agent process | macOS、Linux；Windows 為 alpha | **最適合作為預設方向** |
| Container 或 VM | 完整環境 | 需要 Docker 等 | 最強，但對一般使用者太重 |

- Claude Code 內建的沙箱只管 shell 指令，檔案工具、MCP server 與 hooks 都在外面，而且不支援原生 Windows（[官方比較](https://code.claude.com/docs/en/sandbox-environments)）。
- `srt` 把整個 process 包起來，可限制讀寫路徑與網路。它仍是 beta research preview，設定格式可能改變，且需要 Node.js（以 npm 安裝）。
- 沙箱不能阻止 agent 把**讀得到的內容**傳到**連得到的地方**。允許的目錄和網域都要盡量少。

### 登入狀態

- Claude Code 可以用 `CLAUDE_CONFIG_DIR` 分開設定、紀錄與登入（[說明](https://code.claude.com/docs/en/authentication)）。代價是每個設定檔都要由使用者自己登入一次。
- 我們維持不讀取、不複製憑證，所以 container 方案同樣要在裡面重新登入。
- 用不同設定檔登入多個帳號來增加額度，不在支援範圍內。

### 同時執行

目前全域一次只跑一個工作（`runs_one_running`）。建議初期**可以有多個 agent，但仍依序執行**：官方說明訂閱額度以一般的個人使用為前提，而 [compliance.md](../compliance.md) 的詢問信草稿也寫明是依序執行。要改成並行，應先更新並寄出詢問信。

### 要先實測

1. `srt` 裡的 `claude` 能否讀到 macOS Keychain 的登入。
2. macOS 上，外層沙箱與 agent 內建沙箱能否並存。若不能，只能擇一（推論：可能衝突）。
3. Windows 沒有可靠方案時，主控台要直接寫「此 agent 沒有沙箱」，不能只顯示已啟用。

## 3. LINE 群組

### 平台規則

來源：[群組說明](https://developers.line.biz/en/docs/messaging-api/group-chats/)、[接收訊息](https://developers.line.biz/en/docs/messaging-api/receiving-messages/)、[API 參考](https://developers.line.biz/en/reference/messaging-api/)、[計費](https://developers.line.biz/en/docs/messaging-api/pricing/)。

- 「允許加入群組」預設關閉，要在 LINE 後台打開。
- **一個群組只能有一個 OA**，所以不能在同一個群組放多個 agent 的 OA。
- 提到 bot 時，事件帶有 `mention.mentionees[].isSelf: true`，可以用來判斷是否在叫它。
- 群組的 push 依人數計費：5 人的群組推一則算 5 則。reply 不計費。
- 載入動畫只支援一對一，群組要用文字表示「處理中」。

### 風險

- **所有成員都看得到輸出**，可能包含檔案內容與路徑。
- **按鈕誰都能按**，每次都要核對按的人是不是擁有者。
- **Prompt injection**：其他人的訊息若被帶進 prompt，就可能影響 agent。
- **帳號共用**：讓其他成員使用擁有者的 Claude 額度，會碰到「不得讓他人使用帳號」的條款。
- 其他成員的訊息若送給模型供應商，他們不一定知情。

### 建議的第一版

1. 只有擁有者能觸發，而且必須提到 bot；其他人的訊息不執行、不儲存、不送進 prompt。
2. 群組要由擁有者逐一啟用；未啟用的群組不回應。
3. 權限核准送到**擁有者的一對一聊天**，不在群組顯示。
4. 結果盡量用 reply；過期時沿用「查看結果」按鈕，不自動 push。
5. 群組使用獨立的對話，預設配唯讀或沙箱等級較高的設定檔。

「讓群組成員一起用」不建議放進第一版。若要做，應改用以 API key 計費的 agent，並另訂規格。

### 對程式的影響

`ChatKind::Group` 已存在，但 `channel-line` 的 `convert()` 會丟掉所有非一對一的事件，要加上 `groupId`、發送者與 mention 的解析。owner 檢查要套用到每個 postback。

## 4. 多個 LINE OA

### 做法

- 一個 tunnel 和一個 listener 就夠，每個帳號用自己的路徑，例如 `/line/<帳號代號>/webhook`，並以該帳號的 channel secret 驗證簽章。
- Webhook 的 `destination` 是收到事件的 bot 的 user ID，可以用來再次核對帳號。
- LINE user ID 依 provider 而不同，不能假設同一個人在兩個 OA 有相同的 ID，所以**每個 OA 都要配對一次**。

### 對程式的影響

| 現況 | 要改成 |
|---|---|
| `ChannelId` 固定為 `"line"` | 每個帳號有自己的 ID，現有帳號保留 `"line"` |
| `owner` 資料表只容許一筆 | 每個帳號一筆，但都代表同一位擁有者 |
| `SecretName` 是三個固定名稱 | 金鑰名稱加上帳號代號 |
| 工作目錄是全域設定 | 移到 agent 設定檔 |
| 固定路徑 `/line/webhook` | 每帳號一條，**舊路徑繼續有效** |
| 主控台只有一組 LINE 設定 | 帳號清單，可新增、停用、移除 |

`Broker::new` 已接受多個 channel，`sessions` 也已依 channel 與 chat 分開，這兩處不用大改。

升級時要能自動遷移現有帳號，不需要重新配對，也不需要到 LINE 後台改網址。

使用 quick tunnel 時，網址一變，每個 OA 的 webhook 都要更新。多個 OA 的使用者更適合固定網域。

## 需要你決定

1. 一個 OA 對應一個 agent，是否符合你的想像？還是要在同一個 OA 內切換？
2. 群組是只給你自己在群組裡叫它，還是希望其他成員也能用？後者牽涉帳號條款，做法會很不同。
3. Windows 沒有可靠沙箱時，要允許使用並清楚標示，還是不提供多 agent？

## 還沒確認

- xAI 服務條款與 Meta Subscription Terms 全文
- 各 agent 的 ACP 或 session protocol 實際行為，需要安裝並登入後測試
- 上面「要先實測」的三項沙箱問題
- Anthropic 詢問信尚未寄出；若要做群組或並行，信的內容要先更新
