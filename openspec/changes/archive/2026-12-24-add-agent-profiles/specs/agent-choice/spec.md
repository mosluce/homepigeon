## MODIFIED Requirements

### Requirement: 先選擇 agent 平台
設定的第一步 SHALL 讓使用者選擇 Claude Code 或 Codex。系統 MUST NOT 檢查或執行使用者沒有選擇過的平台。

#### Scenario: 第一次開啟
- **WHEN** 使用者第一次開啟主控台
- **THEN** 只看到 agent 平台的選擇，選擇後才開始檢查

#### Scenario: 既有使用者升級
- **WHEN** 已使用 Claude Code 完成設定的使用者升級
- **THEN** 維持使用 Claude Code，不需要重新設定或配對

#### Scenario: 只使用一個平台
- **WHEN** 使用者只選擇過 Claude Code
- **THEN** 主控台把 Codex 顯示為未使用，且不執行 `codex`

## ADDED Requirements

### Requirement: 同時使用多個平台
Console SHALL 分別顯示每個平台的安裝、版本與登入狀態，並讓使用者在不影響其他平台的情況下加入、重新檢查與登入平台。

#### Scenario: 已登入 Codex 再登入 Claude Code
- **WHEN** 使用 Codex 的使用者在設定加入 Claude Code 並完成登入
- **THEN** 兩個平台都顯示已登入，官方帳號仍由原本的 agent 回覆

#### Scenario: 其中一個平台登出
- **WHEN** Claude Code 的登入失效，而 Codex 正常
- **THEN** 只有 Claude Code 顯示需要登入，使用 Codex 的 agent 照常執行

#### Scenario: 同時登入
- **WHEN** 使用者在 Claude Code 的登入尚未完成時，開始或取消 Codex 的登入
- **THEN** Claude Code 的登入流程不受影響
