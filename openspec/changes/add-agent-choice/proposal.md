## Why

第一次安裝的使用者會同時看到所有檢查結果，不知道先做哪一件；Claude Code 沒安裝時也只有一個說明連結。產品也只支援 Claude Code。

## What Changes

- 設定的第一步改為選擇 agent 平台：Claude Code 或 Codex。
- 環境檢查一次只進行一項，通過才往下；有問題時只顯示那一項與處理方式。
- 安裝 agent 之後，接著引導登入，由 homepigeon 啟動 agent 自己的登入流程。
- 新增 Codex adapter，以官方的 `codex app-server` 執行，權限請求送到 LINE。

## Capabilities

### New Capabilities

- `agent-choice`: 選擇與更換 agent 平台、引導安裝與登入
- `codex-agent`: 以使用者安裝並登入的 Codex 執行工作
- `environment-check`: 逐項進行的檢查（取代 `add-desktop-app` 中一次全部顯示的行為）

## Impact

- 新 crate `agent-codex`；`core` 的 `Agent` 增加登入與能否延續對話
- 既有使用者視為已選擇 Claude Code，不需要重新設定
