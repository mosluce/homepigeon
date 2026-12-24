在自己的電腦上，用自己已登入的 Claude Code 或 Codex，從 LINE 與它對話。安裝與使用方式見 [docs/install.md](https://github.com/mosluce/homepigeon/blob/main/docs/install.md)。

{{changes}}

## 下載

| 電腦 | 檔案 |
|---|---|
| Windows 10 以上（x64） | `windows-setup.exe` |
| Mac，Apple Silicon，macOS 13 以上 | `mac-apple-silicon.dmg` |
| Mac，Intel，macOS 13 以上 | `mac-intel.dmg` |
| Linux（只有命令列） | `linux-x64.tar.gz`、`linux-arm64.tar.gz` |

這是測試版本，**沒有程式碼簽章**，第一次開啟時系統會警告。請先用 `SHA256SUMS` 核對下載的檔案。

## 已知限制

- 只支援 LINE 一對一聊天的文字訊息
- 電腦休眠或關機時收不到訊息
- 聊天室選單還沒有在已有 LINE Official Account Manager 選單的帳號上試過；這種帳號啟用前請先看主控台的說明
- Codex 還沒有以真正登入的帳號從 LINE 完整使用過
- 主控台的 agent 登入按鈕還沒有人實際走完登入；遇到問題時，請直接在 Claude Code 或 Codex 登入
- Anthropic 與 OpenAI 的條款仍有待確認的項目，見 [docs/compliance.md](https://github.com/mosluce/homepigeon/blob/main/docs/compliance.md)
- Windows 與 Linux 只經過自動測試，還沒有以真實的 agent 與 LINE 完整使用過
