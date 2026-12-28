# 條款查核

## Anthropic

查閱日期：2026-12-23。這是對公開文件的解讀，不是法律意見，也不是 Anthropic 的正式答覆。

### 結論

公開文件支持本專案的做法：使用者自行安裝並登入未修改的 `claude`，由本機程式以 `claude -p` 啟動，用量計入使用者自己的方案。尚有四點沒有 Anthropic 的書面確認，見下方；2026-12-28 決定不以取得確認作為 MVP 與公開 beta 的前置條件。

### 依據

| 文件 | 內容 | 對本專案的意義 |
|---|---|---|
| [Agent SDK 與方案說明](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan)（2026-06-15、2026-10-07 更新） | `claude -p` 與 third-party app 用量目前仍計入訂閱額度；10 月更新重申以方案登入時 `claude -p` 計入訂閱額度 | 支持以訂閱使用 `claude -p`；措辭為「目前」，日後可能改變 |
| [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) | 不得提供 Claude.ai 登入、不得代使用者以訂閱憑證轉送請求、不得經手憑證；但不妨礙使用者以自己的訂閱登入未修改的 Claude Code | Broker 不碰憑證。主控台的登入按鈕只啟動使用者自己的 `claude auth login`，由它開啟瀏覽器完成，homepigeon 不讀取過程與結果 |
| 同上 | 訂閱額度以一般的個人使用為前提 | 只允許一位擁有者；每個官方帳號一次執行一個工作，擁有者有多個官方帳號時會同時執行，用量都計入同一份訂閱 |
| 同上 | 在產品中預裝或執行 Claude Code，須同意 Commercial Terms，且不得修改 binary、不得代付或轉售 | 不預裝、不修改；是否適用需確認 |
| 同上 | 可用純文字說明產品執行 Claude Code，不得用於產品名稱或 logo | 名稱為 `homepigeon` |
| [Consumer Terms](https://www.anthropic.com/legal/consumer-terms) | 除使用 API key 或明確允許外，不得以自動化方式存取；不得讓他人使用帳號 | 每次執行都由擁有者本人的訊息觸發；MVP 不做排程與多人共用 |

### 尚待確認

1. 由 LINE 訊息觸發本機的 `claude -p`，是否屬於明確允許的使用方式
2. 不預裝 Claude Code 的本機開源程式，是否仍算「在產品中執行 Claude Code」而須同意 Commercial Terms
3. Team 與 Enterprise 方案的使用者是否適用相同答案
4. 由主控台的按鈕啟動使用者自己的 `claude auth login`，是否不算提供 Claude.ai 登入

官方文件指定的詢問管道是 [contact sales](https://www.anthropic.com/contact-sales)。

### 詢問信草稿（尚未寄出，見[待辦事項](todo.md)）

> Subject: Permitted use of Claude Code from a local open-source messaging bridge
>
> Hello,
>
> We are building homepigeon, a free, open-source program that a user installs on their own computer. It lets that one user send prompts from their own LINE account to the Claude Code CLI on that computer.
>
> - The user installs Claude Code themselves and signs in through Anthropic's own flow. We do not bundle or modify the binary.
> - The program launches `claude -p` locally. It never reads, stores or transmits Claude credentials.
> - If the user is signed out, a button in our local console can start their own `claude auth login`, which then opens Anthropic's page in the browser. We do not read its output.
> - There is no hosted service. Prompts and replies do pass through LINE and the user's tunnel provider.
> - Each installation is for one owner, and every run is triggered by a message from that person. The owner may link several of their own LINE official accounts. Each account runs one prompt at a time, but different accounts can run at the same time, so a few `claude -p` processes may run in parallel on the same subscription.
> - We do not pay for, resell or pool Claude usage.
>
> Could you please confirm:
>
> 1. May a user do this while signed in with their own Free, Pro, Max or Ultra plan, including under the Consumer Terms clause on automated access?
> 2. Since we do not preinstall Claude Code, do the conditions for offering Claude Code in a product apply to us, including agreeing to the Commercial Terms?
> 3. Do the same answers apply to Team and Enterprise users?
> 4. Is it acceptable for our console to start `claude auth login` for the user, as described above?
>
> Thank you.

## OpenAI

查閱日期：2026-12-24。同樣是對公開文件的解讀，不是法律意見，也不是 OpenAI 的正式答覆。

### 結論

以目前的用途（免費、開源、在使用者自己的電腦執行、只服務使用者本人），公開文件支持以 `codex app-server` 執行使用者自己登入的 Codex。OpenAI 同時**建議改用 Sign in with ChatGPT**。改成收費或代管服務就不適用，需要另外向 OpenAI 申請。

### 依據

| 文件 | 內容 | 對本專案的意義 |
|---|---|---|
| [Codex app-server](https://learn.chatgpt.com/docs/app-server) | 用途就是把 Codex 整合進自己的產品，包括登入與核准 | 使用的是官方介面 |
| 同上 | 本機或開源應用若以 app-server 的登入製作，「you can continue using it」，但建議改用 Sign in with ChatGPT；「App-server authentication has never been permitted for commercial or hosted services」 | 目前可用。不得收費或代管 |
| [Terms of Use](https://openai.com/policies/terms-of-use/)（2026-01-01 生效） | 不得分享帳號憑證或讓他人使用帳號；不得繞過用量限制；不得以自動或程式化方式擷取資料或 Output | 只接受一位擁有者，不碰憑證。每次執行都由本人的訊息觸發，把回覆交還給本人 |
| [Service Terms](https://openai.com/policies/service-terms/) 第 10 條 | 下載的軟體不得修改或再散布，但開源元件依其授權 | 不預裝、不修改 `codex` |
| [Sign in with ChatGPT Terms](https://openai.com/policies/sign-in-with-chatgpt-terms/) 3.1 | 請求須來自使用者控制的執行環境並由本人的活動觸發；「Another user’s activity must not trigger requests to the authenticated user’s account」；不得共用或轉售額度；不得收費才能使用 | 目前沒有使用這個登入方式，但現在的做法符合這些條件。多人共用時不能使用個人方案，只能用 API key |
| [Brand guidelines](https://openai.com/brand/) | 可用文字說明使用的技術；不得放進產品名稱或 logo，也不得暗示合作或背書 | 只以文字提到 Codex，不使用 logo |

### 尚待確認

1. app-server 登入的說法是「已經製作的應用可以繼續使用」，沒有明說新的應用是否同樣適用，也沒有承諾期限
2. 該文件沒有說明以 `codex login` 事先登入、再由 app-server 沿用登入狀態，是否等同「app-server authentication」；本專案以較嚴格的解讀處理
3. 條款禁止「以自動或程式化方式擷取資料或 Output」。本專案認為由本人逐次觸發、經官方介面取得自己的回覆不屬於此類，但條款沒有定義範圍

### 其他使用者

- [歐洲經濟區、瑞士與英國的條款](https://openai.com/policies/eu-terms-of-use/)有相同的帳號與自動擷取限制
- Business 與 Enterprise 適用 [Services Agreement](https://openai.com/policies/services-agreement/)：每個帳號只能由一位使用者使用，不得轉售或出租，也有擷取資料的限制（3.1 至 3.3）。使用前請先確認公司允許把內容送到 LINE，並遵守管理員的設定

### 之後的方向

評估改用 [Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source)。好處是符合 OpenAI 的建議，使用者能在 ChatGPT 設定裡看到用量、設定上限與中斷連線。代價是 homepigeon 必須自己保存與更新登入 token，與目前「不經手憑證」的原則衝突，而且它仍有[預覽階段的限制](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)。
