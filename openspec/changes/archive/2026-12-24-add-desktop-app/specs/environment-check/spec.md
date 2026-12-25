## ADDED Requirements

### Requirement: 第一次啟動時檢查環境
首次設定 SHALL 在使用者選擇 agent 之後、選擇工作目錄之前，檢查程式的安裝位置、所選 agent 的安裝、版本與登入狀態、金鑰儲存區、到 LINE 的連線與接收訊息的連接埠，並說明有問題的項目如何處理。MUST NOT 讀取或顯示 agent 的登入憑證；檢查 LINE 的連線時 MUST NOT 傳送使用者的憑證或識別資料。

#### Scenario: 第一次開啟
- **WHEN** 使用者安裝後第一次開啟 homepigeon
- **THEN** 瀏覽器自動開啟主控台，選擇 agent 後開始檢查

#### Scenario: agent 還不能使用
- **WHEN** 找不到所選的 agent、版本過舊或尚未登入
- **THEN** 說明該 agent 的處理方式，完成之前不能繼續

#### Scenario: 從映像檔直接執行
- **WHEN** 使用者在 macOS 沒有先把程式拖到「應用程式」就開啟
- **THEN** 說明要先移動，處理前不能繼續

#### Scenario: 既有使用者升級
- **WHEN** 已完成設定的使用者升級到這個版本
- **THEN** 不需要重新通過環境檢查
