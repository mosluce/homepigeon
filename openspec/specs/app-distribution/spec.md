# app-distribution Specification

## Purpose
定義支援的平台、可驗證的 release、登入後自動啟動、單一執行個體與資料位置，並確保升級到新版本時保留擁有者既有的設定與資料。

## Requirements
### Requirement: 支援的平台
專案 SHALL 為 Windows x64、macOS arm64、Linux x64 與 Linux arm64 產生單一執行檔。執行時 MUST NOT 需要 Rust、Node.js 或另外安裝的資料庫；agent CLI 本身的需求除外。

#### Scenario: 全新的電腦
- **WHEN** 使用者在支援的平台下載並執行 `homepigeon`
- **THEN** 程式可啟動並開啟 console，不需安裝其他 runtime

#### Scenario: Linux 沒有桌面環境
- **WHEN** 使用者在沒有瀏覽器的 Linux 主機執行 `homepigeon open`
- **THEN** 程式印出一次性連結與以 SSH port forwarding 開啟的說明

### Requirement: 可驗證的 release
每次 release SHALL 由 CI 從 tag 建置，並提供所有檔案的 SHA-256。任一平台的建置或測試失敗時 MUST NOT 發佈。

#### Scenario: 單一平台失敗
- **WHEN** Windows 測試失敗，其他平台通過
- **THEN** 不發佈該版本的任何檔案

### Requirement: 登入後自動啟動
系統 SHALL 提供可選的登入後自動啟動，並以目前使用者的身分執行，MUST NOT 要求系統管理員權限。擁有者 MUST 可在 console 的設定開啟與關閉，預設為關閉。背景執行時 MUST NOT 顯示視窗。移除時 MUST 清除其建立的啟動項目。

#### Scenario: 啟用自動啟動
- **WHEN** 使用者在 console 的設定開啟自動啟動，或執行 `homepigeon service install`，並重新登入
- **THEN** broker 在背景執行，且能使用該使用者的 `claude` 登入狀態

#### Scenario: 移除自動啟動
- **WHEN** 使用者在 console 的設定關閉自動啟動，或執行 `homepigeon service uninstall`
- **THEN** 啟動項目被移除，設定與紀錄保留，執行中的 broker 不受影響

#### Scenario: 執行檔已移動
- **WHEN** 自動啟動指向另一個位置的執行檔或資料目錄
- **THEN** console 說明這一點，並可改為啟動現在這一份

#### Scenario: 結束背景執行的 broker
- **WHEN** 使用者執行 `homepigeon stop`
- **THEN** broker 清理後結束，指令在它完全結束後才返回

### Requirement: 單一執行個體與資料位置
系統 SHALL 將資料存放於各平台慣用的使用者資料目錄，並限制只有目前使用者可存取。同一資料目錄 MUST 同時只有一個 daemon。

#### Scenario: 重複啟動
- **WHEN** daemon 已在執行，使用者再次啟動
- **THEN** 第二個程式說明 daemon 已在執行後結束，不影響原本的 daemon

### Requirement: 升級保留資料
新版本 SHALL 在啟動時自動遷移舊資料，並 MUST 在遷移前備份。舊版程式遇到較新的資料格式時 MUST 拒絕啟動，且不更動資料。

#### Scenario: 升級
- **WHEN** 使用者以新版執行檔取代舊版並啟動
- **THEN** 設定、配對與待領結果保留

#### Scenario: 降級
- **WHEN** 舊版程式開啟已由新版遷移的資料
- **THEN** 程式說明版本不相容後結束，資料不變

