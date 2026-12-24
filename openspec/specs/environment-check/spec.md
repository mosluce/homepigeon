# environment-check Specification

## Purpose
在設定時逐項檢查這台電腦是否具備執行 homepigeon 與所選 agent 的條件，一次只處理一個問題，並以擁有者看得懂的方式說明該如何處理。

## Requirements
### Requirement: 第一次啟動時檢查環境
選擇 agent 之後，設定 SHALL 檢查程式位置、所選 agent 的安裝、版本與登入狀態、金鑰儲存區、到 LINE 的連線與接收訊息的連接埠，並顯示結果與處理方式。MUST NOT 讀取或顯示 agent 的登入憑證。

#### Scenario: 第一次開啟
- **WHEN** 使用者安裝後第一次開啟 homepigeon
- **THEN** 瀏覽器自動開啟主控台，選擇 agent 後開始檢查

#### Scenario: 從映像檔直接執行
- **WHEN** 使用者在 macOS 沒有先把程式拖到「應用程式」就開啟
- **THEN** 說明要先移動，處理前不能繼續

#### Scenario: 既有使用者升級
- **WHEN** 已完成設定的使用者升級到這個版本
- **THEN** 不需要重新通過環境檢查

### Requirement: 逐項檢查
環境檢查 SHALL 依序進行，一次只顯示目前這一項與已完成的項目，MUST NOT 先列出尚未進行的項目。

#### Scenario: 一切正常
- **WHEN** 每一項都通過
- **THEN** 不需要操作就依序進行到最後，並可以繼續設定

#### Scenario: 必要項目有問題
- **WHEN** 安裝位置、agent 安裝或登入沒有通過
- **THEN** 停在那一項並說明處理方式，通過之前不能繼續

#### Scenario: 其他項目有問題
- **WHEN** 金鑰儲存區、LINE 連線或連接埠沒有通過
- **THEN** 停在那一項，使用者可以重新檢查或先略過

