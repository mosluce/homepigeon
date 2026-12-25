## ADDED Requirements

### Requirement: 使用沙箱時的讀取範圍
Codex agent 使用沙箱時，系統 SHALL 把 Codex 的讀取限制在該 agent 的範圍，且 MUST NOT 受使用者或專案的 Codex 設定放寬。無法同時限制指令、檔案工具與 MCP server，或無法維持修改前先詢問時，MUST 標示為「沒有沙箱」。

#### Scenario: 使用者設定允許更多路徑
- **WHEN** 使用者的 Codex 設定允許讀取整個磁碟
- **THEN** 使用沙箱的 agent 仍只能讀取自己的範圍

#### Scenario: 核准離開沙箱的指令
- **WHEN** Codex 要求在沙箱外執行指令，擁有者按下「允許」
- **THEN** 指令仍讀不到範圍以外的檔案

#### Scenario: 無法完整限制
- **WHEN** 這台電腦上的 Codex 無法通過沙箱的測試
- **THEN** 該 agent 標示「沒有沙箱」，不會顯示為使用沙箱
