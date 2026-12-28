# codex-agent Specification

## Purpose
以擁有者安裝並登入、未修改的 Codex 執行工作，並確保修改檔案、連線網路與離開沙箱的操作都先經過擁有者同意，不受使用者設定中的略過模式影響。
## Requirements
### Requirement: 執行使用者的 Codex
系統 SHALL 直接執行使用者安裝並登入、未修改的 `codex`，並支援延續對話、停止與執行時限。MUST NOT 讀取它的憑證。

#### Scenario: 延續對話
- **WHEN** 同一個聊天在同一個工作目錄送出下一則訊息
- **THEN** 延續先前的 Codex 對話

#### Scenario: 停止
- **WHEN** 擁有者傳送 `/stop`
- **THEN** Codex 與它啟動的所有 process 都結束

### Requirement: 由擁有者核准
修改檔案、連線網路與離開沙箱的指令 SHALL 先取得擁有者同意，且 MUST NOT 受使用者設定中的略過模式影響。Agent 使用沙箱時，可以寫入工作目錄，但修改檔案與執行指令前 MUST 詢問，包含只讀取的指令。無法完整顯示內容或沒有回應時 MUST 拒絕。

#### Scenario: 使用者平常允許全部操作
- **WHEN** 使用者的 Codex 設定為不詢問且沒有沙箱
- **THEN** 從 LINE 觸發的修改仍要核准

#### Scenario: 只讀取
- **WHEN** agent 沒有使用 homepigeon 的沙箱，Codex 只讀取檔案
- **THEN** 不詢問擁有者

#### Scenario: 使用沙箱時執行指令
- **WHEN** 使用沙箱的 Codex 要在工作目錄執行會寫入檔案的指令，擁有者按下「允許」
- **THEN** 指令可以寫入工作目錄；擁有者拒絕時則不執行

#### Scenario: 專案內的設定
- **WHEN** 工作目錄含有使用者尚未信任的 `.codex` 設定
- **THEN** 不會生效，也不會被標為信任

### Requirement: 使用沙箱時的讀取範圍
Codex agent 使用沙箱時，系統 SHALL 把 Codex 的讀取限制在該 agent 的範圍，且 MUST NOT 受使用者或專案的 Codex 設定放寬。無法同時限制指令、檔案工具與 MCP server，或無法維持修改前先詢問時，MUST 標示為「沒有沙箱」。

#### Scenario: 使用者設定允許更多路徑
- **WHEN** 使用者的 Codex 設定允許讀取整個磁碟
- **THEN** 使用沙箱的 agent 仍只能讀取自己的範圍

#### Scenario: 核准離開沙箱的指令
- **WHEN** Codex 要求在沙箱外執行指令，擁有者按下「允許」
- **THEN** 指令仍讀不到範圍以外的檔案

#### Scenario: 沒有網路
- **WHEN** 使用沙箱的 Codex 執行需要網路的指令，擁有者按下「允許」
- **THEN** 連線失敗，也連不到這台電腦上其他程式的 socket

#### Scenario: 無法完整限制
- **WHEN** 這台電腦上的 Codex 無法通過沙箱的測試
- **THEN** 該 agent 標示「沒有沙箱」，不會顯示為使用沙箱

