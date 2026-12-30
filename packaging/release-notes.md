在自己的電腦上，用自己已登入的 Claude Code 或 Codex，從 LINE 與它對話。安裝與使用方式見 [docs/install.md](https://github.com/mosluce/homepigeon/blob/main/docs/install.md)。

{{changes}}

## 下載

| 電腦 | 檔案 |
|---|---|
| Windows 10 以上（x64），或 Windows 11（Arm，由系統模擬執行） | `windows-setup.exe` |
| Mac，Apple Silicon，macOS 13 以上 | `mac-apple-silicon.dmg` |
| Linux（只有命令列） | `linux-x64.tar.gz`、`linux-arm64.tar.gz` |

這是測試版本。macOS 版有 Developer ID 簽章，並經過 Apple 公證。**Windows 版沒有程式碼簽章**，第一次開啟時系統會警告，請先用 `SHA256SUMS` 核對下載的檔案。

## 已知限制

- 只支援 LINE 一對一聊天的文字訊息
- 電腦休眠或關機時收不到訊息，期間傳送的訊息可能遺失。喚醒後可能需要幾分鐘才恢復，見[離線時的訊息](https://github.com/mosluce/homepigeon/blob/main/docs/line.md#離線時的訊息)
- 臨時網址由 Cloudflare 提供，**有時會連不上**（顯示 HTTP 530 或一直離線）。請稍後再試，或改用自己的 Cloudflare Tunnel
- Windows 沒有沙箱，agent 可能讀得到這台電腦上的其他檔案
- 圖文選單還沒有在已有 LINE Official Account Manager 圖文選單的帳號上試過；這種帳號啟用前請先看主控台的說明
- Anthropic 與 OpenAI 的條款仍有待確認的項目，見 [docs/compliance.md](https://github.com/mosluce/homepigeon/blob/main/docs/compliance.md)
- Windows 與 Linux 只在 Arm 虛擬機以 Claude Code 和一個官方帳號完整使用過；x64 的電腦、Codex 與多個官方帳號只經過自動測試
