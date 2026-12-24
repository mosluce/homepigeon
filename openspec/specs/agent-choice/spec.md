# agent-choice Specification

## Purpose
讓擁有者選擇由哪一個 agent 平台（Claude Code 或 Codex）處理 LINE 訊息，並引導完成安裝與登入。安裝與登入都由擁有者與 agent 自己的流程進行，homepigeon 不經手憑證。

## Requirements
### Requirement: 先選擇 agent 平台
設定的第一步 SHALL 讓使用者選擇 Claude Code 或 Codex，選擇之前 MUST NOT 檢查或執行任何 agent。

#### Scenario: 第一次開啟
- **WHEN** 使用者第一次開啟主控台
- **THEN** 只看到 agent 的選擇，選擇後才開始檢查

#### Scenario: 既有使用者升級
- **WHEN** 已使用 Claude Code 完成設定的使用者升級
- **THEN** 維持使用 Claude Code，不需要重新設定或配對

#### Scenario: 更換 agent
- **WHEN** 使用者在設定改選另一個 agent
- **THEN** 引導完成它的安裝與登入，之後的訊息以新的對話開始並說明原因

### Requirement: 引導安裝
找不到所選 agent 時 SHALL 顯示該作業系統的官方安裝指令與說明連結，並在安裝完成後自動進到下一項。MUST NOT 自行安裝 agent。

#### Scenario: 安裝完成
- **WHEN** 頁面開著，使用者在終端機完成安裝
- **THEN** 不需要按任何按鈕就進到登入

### Requirement: 引導登入
agent 已安裝但尚未登入時 SHALL 提供按鈕，啟動 agent 自己的登入流程，完成後自動繼續。MUST NOT 讀取、保存或記錄登入憑證與登入網址。

#### Scenario: 登入成功
- **WHEN** 使用者按下登入並在瀏覽器完成
- **THEN** 自動進到下一項檢查

#### Scenario: 沒有完成登入
- **WHEN** 使用者取消、逾時或登入失敗
- **THEN** 停在同一項，可以再試一次，並說明如何在終端機登入

