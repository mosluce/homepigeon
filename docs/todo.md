# 待辦事項

這裡的項目不是 MVP 與公開 beta 的前置條件，何時進行另行決定。

- [ ] 寄出 [compliance.md](compliance.md) 的詢問信，並把 Anthropic 的書面答覆記錄在該文件
- [ ] 用原本就在 LINE Official Account Manager 設定選單的真實帳號，確認主控台顯示的情況，以及移除 homepigeon 的選單後，原本的選單會再出現
- [ ] 在 macOS 實測真實的睡眠與喚醒，使用固定網址：
  - 睡眠 3 分鐘，喚醒且網路恢復後 2 分鐘內自動連線，之後傳送的訊息有回覆
  - 工作執行到一半時睡眠 15 分鐘，喚醒後工作會完成或說明中斷，之後傳送的訊息有回覆
  - 開啟 LINE 的 Webhook redelivery，確認睡眠期間傳送的訊息是否會補送

  2026-12-28 以臨時網址試過一次，睡眠約 3 分半，喚醒後約 6 分 42 秒才恢復，超過規格的 2 分鐘，期間傳送的一則訊息沒有送達。同一段時間另外開啟的臨時網址也無法使用，因此無法判斷是否與睡眠有關。
- [ ] 補測 2026-12 三平台實測沒有涵蓋的部分：
  - x64 的 Windows 與 Linux 電腦。目前測過的都是 arm64 虛擬機，其中 Windows 以模擬方式執行 x64 版
  - Windows：以臨時網址收訊息（實測時 Cloudflare 的臨時網址故障，改用自己的 Cloudflare Tunnel）
  - Windows 與 Linux：兩個官方帳號、Codex、使用者自己的 MCP server
