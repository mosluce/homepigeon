# app-installer Specification

## Purpose
提供一般使用者不需要終端機就能使用的安裝檔，並定義升級與移除時的行為，以及發佈之前必須在自動化環境中通過的安裝測試。

## Requirements
### Requirement: 安裝檔
每次 release SHALL 為 macOS（arm64）提供 `.dmg`，為 Windows x64 提供安裝程式，為 Linux 提供壓縮檔。安裝 MUST NOT 需要系統管理員帳號以外的額外軟體；Windows 的安裝 MUST NOT 要求系統管理員權限。

#### Scenario: 在 Windows 安裝
- **WHEN** 使用者執行安裝程式
- **THEN** homepigeon 安裝給目前使用者，開始功能表出現項目，完成後可直接開啟

#### Scenario: 在 macOS 安裝
- **WHEN** 使用者開啟 `.dmg`
- **THEN** 看到 homepigeon 與「應用程式」捷徑，拖曳即完成

### Requirement: 升級與移除
升級 SHALL 保留設定、配對與紀錄。Windows 的升級與移除 MUST 先結束執行中的 homepigeon；移除 MUST 清除自動啟動項目並保留資料。

#### Scenario: Windows 升級
- **WHEN** homepigeon 執行中，使用者執行新版安裝程式
- **THEN** 舊版結束並被取代，設定保留

#### Scenario: Windows 移除
- **WHEN** 使用者移除 homepigeon
- **THEN** 程式與自動啟動項目被移除，資料目錄保留

### Requirement: 發佈前測試安裝檔
CI SHALL 從產生的安裝檔安裝並啟動程式，失敗時 MUST NOT 發佈。

#### Scenario: 安裝檔損壞
- **WHEN** 安裝後的程式無法啟動
- **THEN** 不發佈該版本的任何檔案

