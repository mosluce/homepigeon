# console-ui Specification

## Purpose
定義本機主控台如何顯示目前的狀態、設定與紀錄，讓擁有者看得出訊息斷在哪裡，並找得到要改的設定。範圍包含狀態頁、設定頁、設定頁上的圖文選單、紀錄頁，以及自動更新、鍵盤操作與窄視窗的行為。

## Requirements
### Requirement: 一句話說明現況
狀態頁 SHALL 在最前面以一句話說明目前最需要知道的事，並 MUST 與選單列圖示的狀態一致。

#### Scenario: 一切正常
- **WHEN** 所有元件正常，且沒有工作
- **THEN** 頁面說明已連線，可以傳送訊息

#### Scenario: 等待決定
- **WHEN** 有權限請求等待決定
- **THEN** 頁面說明 agent 在等擁有者決定，並顯示完整的請求與決定的按鈕

#### Scenario: 同時斷線
- **WHEN** 有請求等待決定，且公開網址離線
- **THEN** 頁面仍標示公開網址離線，並提供處理方式

### Requirement: 訊息的路線
狀態頁 SHALL 依訊息經過的順序顯示配對的 LINE、官方帳號、公開網址、這台電腦與 agent 的狀態。異常 MUST 標示在發生的那一站，並提供原因與前往對應設定的連結。狀態 MUST NOT 只以顏色或圖形表示。

#### Scenario: 公開網址離線
- **WHEN** tunnel 離線，webhook 因此等待
- **THEN** 只有公開網址標示為異常，連結開啟設定頁並展開公開網址

#### Scenario: webhook 由其他服務使用
- **WHEN** 官方帳號的 webhook 指向其他服務
- **THEN** 官方帳號標示為異常，連結前往可以同意改用的設定

#### Scenario: 查看細節
- **WHEN** 擁有者展開連線細節
- **THEN** 頁面顯示每個元件的狀態與網址等資訊，且自動更新後仍保持展開

### Requirement: 設定的分組與總覽
設定頁 SHALL 將設定分為「一般」（工作目錄、公開網址、自動啟動）、「Agents」（可使用的 agent）與「LINE」（憑證、配對、圖文選單、主動通知）。每一項 MUST 在展開前就顯示名稱與目前的值或狀態。

#### Scenario: 開啟設定頁
- **WHEN** 擁有者直接開啟設定頁
- **THEN** 所有項目依上述順序列出，且沒有展開任何表單

#### Scenario: 其他 agent
- **WHEN** 正在使用 Claude Code
- **THEN** Claude Code 標示為使用中，Codex 提供改用的操作，且不宣稱它是否已登入

#### Scenario: 前往特定項目
- **WHEN** 擁有者從狀態頁前往某一項設定
- **THEN** 設定頁展開該項並捲動到它

### Requirement: 直接操作開關
自動啟動與圖文選單 SHALL 可在設定頁的列上直接開關，不需要先進入其他頁面。開關 MUST 顯示實際的狀態；狀態不是開或關，或無法得知時，MUST NOT 顯示成開或關。

#### Scenario: 關閉自動啟動
- **WHEN** 自動啟動為開啟，擁有者按下開關
- **THEN** 系統關閉自動啟動，並在該項顯示結果

#### Scenario: 啟動的是另一份
- **WHEN** 自動啟動指向另一份 homepigeon
- **THEN** 該項說明這個情況，並提供改用這一份或關閉

### Requirement: 設定頁上的圖文選單
設定頁 SHALL 使用「圖文選單」這個名稱，並顯示官方帳號目前的圖文選單狀態。查詢 LINE MUST NOT 延遲或阻擋其他設定，且 MUST NOT 隨頁面的自動更新重複進行。

#### Scenario: 啟用中
- **WHEN** 官方帳號正在使用 homepigeon 的圖文選單
- **THEN** 開關顯示為開啟，擁有者可以直接關閉

#### Scenario: 已有其他選單
- **WHEN** 官方帳號使用其他服務的選單，擁有者打開開關
- **THEN** 頁面先說明影響，擁有者確認前不變更選單

#### Scenario: 查不到選單
- **WHEN** LINE 回報沒有預設選單，擁有者打開開關
- **THEN** 頁面先說明無法查詢以 LINE Official Account Manager 建立的選單，確認後才啟用

#### Scenario: 連不上 LINE
- **WHEN** 查詢圖文選單失敗
- **THEN** 該項顯示無法取得狀態、原因與重試的方式，其他設定仍可使用

#### Scenario: 停留在設定頁
- **WHEN** 設定頁開啟後自動更新多次
- **THEN** 系統只向 LINE 查詢一次圖文選單

### Requirement: 結果顯示在操作的地方
在設定頁送出變更後，系統 SHALL 回到同一項並顯示結果。失敗時 MUST 展開該項、說明沒有儲存與原因，並在可歸於單一欄位時顯示於該欄位旁。輸入的內容 MUST 保留，但祕密 MUST NOT 保留或回傳。

#### Scenario: 網址格式錯誤
- **WHEN** 擁有者選擇自己的 Cloudflare Tunnel，並填入格式錯誤的網址
- **THEN** 公開網址保持展開與原本的選擇，錯誤顯示在網址欄位旁，網址保留而 token 為空白

#### Scenario: LINE 拒絕憑證
- **WHEN** LINE 不接受填入的 channel access token
- **THEN** 錯誤顯示在該欄位旁，頁面不含填入的憑證

### Requirement: 自動更新不干擾操作
自動更新 MUST NOT 收合擁有者展開的項目、清除輸入的內容，或在請求與工作沒有改變時停用按鈕。

#### Scenario: 工作執行中
- **WHEN** 只有執行時間改變
- **THEN** 停止與決定的按鈕維持可用

#### Scenario: 請求換成另一個
- **WHEN** 顯示的權限請求換成另一個
- **THEN** 決定的按鈕短暫停用，避免誤按

### Requirement: 紀錄頁
紀錄頁 SHALL 先列出工作，並將刪除紀錄收合在最後。刪除前 MUST 要求確認。

#### Scenario: 刪除紀錄
- **WHEN** 擁有者展開刪除紀錄
- **THEN** 頁面說明刪除的範圍，勾選確認後才能刪除

### Requirement: 可及性與顯示
主控台的所有操作 SHALL 可用鍵盤完成，焦點 MUST 清楚可見，開關 MUST 讓輔助技術讀出名稱與狀態。頁面 SHALL 支援淺色與深色，在 320 CSS px 寬度下 MUST NOT 出現水平捲動。

#### Scenario: 使用鍵盤
- **WHEN** 擁有者只用鍵盤展開公開網址、選擇來源並儲存
- **THEN** 每一步都看得到焦點位置，並能完成操作

#### Scenario: 窄視窗
- **WHEN** 視窗寬度為 320 CSS px，且工作目錄的路徑很長
- **THEN** 內容換行顯示，沒有水平捲動
