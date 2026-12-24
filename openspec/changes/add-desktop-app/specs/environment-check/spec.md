## ADDED Requirements

### Requirement: 第一次啟動時檢查環境
設定的第一步 SHALL 檢查程式位置、Claude Code 的安裝、版本與登入狀態、金鑰儲存區、接收訊息的連接埠、到 LINE 的連線與 cloudflared，並逐項顯示結果與處理方式。MUST NOT 讀取或顯示 agent 的登入憑證。

#### Scenario: 第一次開啟
- **WHEN** 使用者安裝後第一次開啟 homepigeon
- **THEN** 瀏覽器自動開啟主控台並顯示檢查結果

#### Scenario: 缺少 Claude Code
- **WHEN** 找不到 Claude Code、版本過舊或尚未登入
- **THEN** 說明處理方式，完成並重新檢查前不能繼續

#### Scenario: 從映像檔直接執行
- **WHEN** 使用者在 macOS 沒有先把程式拖到「應用程式」就開啟
- **THEN** 說明要先移動，處理前不能繼續

#### Scenario: 不影響設定的問題
- **WHEN** 只有連接埠、LINE 連線或金鑰儲存區未通過
- **THEN** 顯示提醒，使用者仍可繼續

#### Scenario: 既有使用者升級
- **WHEN** 已完成設定的使用者升級到這個版本
- **THEN** 不需要重新通過環境檢查
