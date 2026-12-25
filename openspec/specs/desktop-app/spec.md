# desktop-app Specification

## Purpose
讓擁有者以常駐圖示使用 homepigeon，不需要終端機。桌面程式負責看管 broker、顯示狀態、讓 agent 找得到需要的工具，並在登入後自動啟動。

## Requirements
### Requirement: 常駐圖示
macOS 與 Windows 的桌面程式 SHALL 在選單列或通知區域顯示圖示，MUST NOT 顯示終端機視窗或 Dock 圖示。選單 MUST 顯示目前狀態，並可開啟主控台、重新啟動、開啟 log 資料夾與結束。

#### Scenario: 開啟程式
- **WHEN** 使用者開啟 homepigeon
- **THEN** broker 在背景啟動，圖示出現，不需要終端機

#### Scenario: 需要使用者處理
- **WHEN** 設定未完成、連線異常或有權限請求等待決定
- **THEN** 圖示加上標記，選單以文字說明

#### Scenario: 再次開啟
- **WHEN** homepigeon 已在執行，使用者再次開啟它
- **THEN** 瀏覽器開啟主控台，不會有第二個圖示或 broker

#### Scenario: 結束
- **WHEN** 使用者在選單選擇結束
- **THEN** 執行中的 agent、tunnel 與 broker 都結束，圖示消失

### Requirement: 看管 broker
桌面程式 SHALL 啟動 broker，或接上已在執行的 broker。Broker 正常結束時桌面程式 MUST 跟著結束；異常結束時 MUST 保留圖示、說明並提供重新啟動。

#### Scenario: broker 異常結束
- **WHEN** broker 意外結束
- **THEN** 選單顯示已停止，使用者可重新啟動

#### Scenario: 已有 broker
- **WHEN** broker 已從 CLI 啟動，使用者開啟桌面程式
- **THEN** 桌面程式接上它，不啟動第二個

### Requirement: agent 找得到工具
在 macOS，桌面程式 SHALL 以使用者登入 shell 的 `PATH` 啟動 broker，MUST NOT 帶入其他只存在於 shell 的變數。取得失敗時 MUST 仍能啟動。

#### Scenario: 從 Finder 開啟
- **WHEN** 使用者的工具安裝在 shell 設定檔加入的目錄
- **THEN** agent 能使用這些工具

### Requirement: 自動啟動桌面程式
安裝了桌面程式時，自動啟動 SHALL 啟動桌面程式，且 MUST NOT 自行開啟瀏覽器。

#### Scenario: 登入電腦
- **WHEN** 自動啟動已開啟，使用者登入
- **THEN** 圖示出現，broker 在背景執行，沒有開啟瀏覽器

