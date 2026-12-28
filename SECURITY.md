# 回報安全問題

**請不要用公開的 issue 或 pull request 回報安全漏洞。**

請到這個專案的 [Security 頁面私下回報](https://github.com/mosluce/homepigeon/security/advisories/new)，需要登入 GitHub。只有你和專案的維護者看得到內容。

You can report a vulnerability in English through the same [private form](https://github.com/mosluce/homepigeon/security/advisories/new). Please do not open a public issue.

## 請附上

- homepigeon 的版本與作業系統
- 重現的步驟，以及攻擊者能做到什麼
- 使用的 agent 平台與版本，如果有關

**請先移除** LINE 的 channel secret 與 access token、agent 的登入資料、LINE user ID，以及對話內容。

## 支援的版本

只修正最新發佈的版本，請先更新再確認問題是否仍然存在。

## 哪些算是漏洞

例如：沒有配對的人能讓 agent 做事、略過 LINE 簽章或主控台登入、沒有取得允許就執行需要詢問的操作，或洩漏保存的金鑰。

已知的限制寫在[安全與隱私](docs/security.md)，例如以你的身分執行的程式沒有防護。如果實際的行為比文件寫的更危險，也請回報。

Claude Code、Codex、LINE 或 cloudflared 本身的漏洞，請向它們的維護者回報。
