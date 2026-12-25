## MODIFIED Requirements

### Requirement: 管理 agent
Console SHALL 讓擁有者建立、修改與移除多個 agent。每個 agent MUST 有不重複的名稱、一個平台與一個工作目錄；多個 agent 可以使用同一個平台。平台在建立後 MUST NOT 更改。

#### Scenario: 建立第二個 agent
- **WHEN** 擁有者已有使用 Codex 的 agent，再以 Claude Code 與另一個工作目錄建立 agent
- **THEN** 兩個 agent 都出現在清單，原本的 agent 與它的對話不受影響

#### Scenario: 名稱重複
- **WHEN** 擁有者輸入空白或已使用的名稱
- **THEN** 系統不儲存並說明原因

#### Scenario: 說明看得到的範圍
- **WHEN** 擁有者建立或查看 agent
- **THEN** 頁面說明它是否使用沙箱；沒有沙箱時，說明它可能讀得到其他 agent 與這台電腦上的其他檔案
