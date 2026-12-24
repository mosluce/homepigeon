# 條款查核

## Anthropic

查閱日期：2026-12-23。這是對公開文件的解讀，不是法律意見，也不是 Anthropic 的正式答覆。

### 結論

公開文件支持本專案的做法：使用者自行安裝並登入未修改的 `claude`，由本機程式以 `claude -p` 啟動，用量計入使用者自己的方案。尚有四點需要 Anthropic 書面確認，見下方。

### 依據

| 文件 | 內容 | 對本專案的意義 |
|---|---|---|
| [Agent SDK 與方案說明](https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan)（2026-06-15、2026-10-07 更新） | `claude -p` 與 third-party app 用量目前仍計入訂閱額度；10 月更新重申以方案登入時 `claude -p` 計入訂閱額度 | 支持以訂閱使用 `claude -p`；措辭為「目前」，日後可能改變 |
| [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) | 不得提供 Claude.ai 登入、不得代使用者以訂閱憑證轉送請求、不得經手憑證；但不妨礙使用者以自己的訂閱登入未修改的 Claude Code | Broker 不碰憑證。主控台的登入按鈕只啟動使用者自己的 `claude auth login`，由它開啟瀏覽器完成，homepigeon 不讀取過程與結果 |
| 同上 | 訂閱額度以一般的個人使用為前提 | 只允許一位擁有者、依序執行 |
| 同上 | 在產品中預裝或執行 Claude Code，須同意 Commercial Terms，且不得修改 binary、不得代付或轉售 | 不預裝、不修改；是否適用需確認 |
| 同上 | 可用純文字說明產品執行 Claude Code，不得用於產品名稱或 logo | 名稱為 `homepigeon` |
| [Consumer Terms](https://www.anthropic.com/legal/consumer-terms) | 除使用 API key 或明確允許外，不得以自動化方式存取；不得讓他人使用帳號 | 每次執行都由擁有者本人的訊息觸發；MVP 不做排程與多人共用 |

### 尚待確認

1. 由 LINE 訊息觸發本機的 `claude -p`，是否屬於明確允許的使用方式
2. 不預裝 Claude Code 的本機開源程式，是否仍算「在產品中執行 Claude Code」而須同意 Commercial Terms
3. Team 與 Enterprise 方案的使用者是否適用相同答案
4. 由主控台的按鈕啟動使用者自己的 `claude auth login`，是否不算提供 Claude.ai 登入

官方文件指定的詢問管道是 [contact sales](https://www.anthropic.com/contact-sales)。

### 詢問信草稿（尚未寄出）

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
> - Each installation accepts one paired owner, and every run is triggered by a message from that person. Runs are sequential.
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

**尚未查核 OpenAI 的使用條款**，公開發佈前需要完成。目前只確認了技術文件：`codex app-server` 是 [OpenAI 說明用來嵌入其他產品的介面](https://learn.chatgpt.com/docs/app-server)（查閱日期：2026-12-24）。做法與 Claude Code 相同：使用者自行安裝並登入未修改的 `codex`，homepigeon 不碰憑證，只接受一位擁有者並依序執行。
