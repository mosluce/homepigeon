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
修改檔案、連線網路與離開沙箱的指令 SHALL 先取得擁有者同意，且 MUST NOT 受使用者設定中的略過模式影響。無法完整顯示內容或沒有回應時 MUST 拒絕。

#### Scenario: 使用者平常允許全部操作
- **WHEN** 使用者的 Codex 設定為不詢問且沒有沙箱
- **THEN** 從 LINE 觸發的修改仍要核准

#### Scenario: 只讀取
- **WHEN** Codex 只在沙箱內讀取檔案
- **THEN** 不詢問擁有者

#### Scenario: 專案內的設定
- **WHEN** 工作目錄含有使用者尚未信任的 `.codex` 設定
- **THEN** 不會生效，也不會被標為信任

