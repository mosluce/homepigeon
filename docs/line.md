# 設定 LINE 官方帳號與公開網址

建議使用專用的官方帳號。如果帳號已連接其他服務，改用 homepigeon 後，原本的服務就收不到訊息；主控台會先詢問，不會自行覆寫。

## 1. 官方帳號

1. 在 [LINE Official Account Manager](https://manager.line.biz/) 建立官方帳號，並在「設定 → Messaging API」啟用 Messaging API。
2. 在「設定 → 回應設定」開啟 **Webhook**，並關閉**自動回應訊息**。
3. 用自己的 LINE 把官方帳號加為好友。

## 2. 憑證

在 [LINE Developers Console](https://developers.line.biz/console/) 開啟這個帳號的 channel：

- **Basic settings** 分頁的 Channel secret
- **Messaging API** 分頁最下方發行的 Channel access token（long-lived）

只填進本機的主控台，不要貼到聊天、issue 或 log。

## 3. 公開網址

LINE 需要一個 HTTPS 網址才能把訊息送到你的電腦。

| 方式 | 適合 | 說明 |
|---|---|---|
| 臨時網址（quick tunnel） | 試用 | 不需要帳號。每次啟動都會改變，homepigeon 會自動更新 LINE；Cloudflare 不保證可用，[可能中斷](#離線時的訊息) |
| 自己的 Cloudflare Tunnel | 長期使用 | 需要 Cloudflare 帳號與已加入 Cloudflare 的網域 |
| 自備網址 | 已有反向代理 | 轉送到 `http://127.0.0.1:47381` |

### 自己的 Cloudflare Tunnel

1. 在 Cloudflare dashboard 的 **Networking → Tunnels** 建立新的 tunnel。不要沿用其他用途的 tunnel。
2. 複製畫面上的安裝指令，但**不要執行**。整段貼到主控台即可，homepigeon 會取出其中的 token。
3. 在 tunnel 的 **Routes** 新增 **Published application**：選擇 subdomain 與網域，Path 留空，Service URL 填 `http://127.0.0.1:47381`。
4. 這個網址不要加上 Cloudflare Access，否則 LINE 會被擋住。

### 離線時的訊息

電腦睡眠、關機或公開網址中斷時，LINE 送不到訊息。**這些訊息預設會遺失，homepigeon 不知道你傳過，也不會通知你。** 一段時間沒有回覆時，請先查看主控台的狀態，恢復後再傳一次。

臨時網址可能在使用中失效。homepigeon 會自動更換網址並更新 LINE，但 Cloudflare 的服務不穩時，可能要好幾分鐘才會恢復。長期使用請改用自己的 Cloudflare Tunnel。

也可以讓 LINE 重送沒有送達的訊息，這個功能預設關閉：

1. 在 [LINE Developers Console](https://developers.line.biz/console/) 開啟這個帳號的 channel，進入 **Messaging API** 分頁。
2. 確認 **Use webhook** 已開啟。
3. 開啟 **Webhook redelivery**，並閱讀畫面上的說明。有多個官方帳號時，每個都要開啟。

開啟前請先了解：

- **不保證送達。** LINE 沒有公布重送的次數與間隔，也沒有說明更換網址後是否會送到新的網址，見 [LINE 的說明](https://developers.line.biz/en/docs/messaging-api/receiving-messages/)。
- 重送的訊息可能較晚才到，順序也可能不同。agent 收到後會照常執行，不想執行時請傳送 `/stop`。
- 同一則訊息重複送達時，homepigeon 只會處理一次。

## 4. 配對

在主控台產生配對碼，從你的 LINE 傳給官方帳號。之後只有這個 LINE 帳號能使用，其他人的訊息會被忽略。

**只能配對你自己的 LINE 帳號。** 讓其他人配對，等於讓對方操作這台電腦，並使用你的 agent 訂閱。

## 使用

| 傳送 | 作用 |
|---|---|
| 任何文字 | 交給目前負責回覆的 agent |
| `/new` | 開始新的對話 |
| `/stop` | 停止目前的工作 |
| `/status` | 查看狀態，以及由哪一個 agent 回覆 |

### 圖文選單

不想打指令的話，可以在主控台的「設定 → LINE → 圖文選單」開啟；有多個官方帳號時，先在那裡選擇帳號。聊天室下方會出現**新對話**、**停止**、**狀態**三個按鈕，效果和上表的指令相同。

- 圖文選單只在手機顯示，LINE 電腦版沒有。變更後要重新開啟聊天室，可能需要一分鐘
- 開啟聊天室的人都看得到圖文選單，但只有配對的帳號按了才有作用
- 官方帳號已有其他圖文選單時，主控台會先詢問。homepigeon 不會刪除別人的圖文選單
- **用 LINE Official Account Manager 建立的圖文選單，homepigeon 可能查不到。** 啟用後會改為顯示 homepigeon 的圖文選單；依 LINE 的顯示順序，關閉後原本的會再出現
- 升級後如果圖文選單有新版，要在同一個位置按「更新」。舊的在那之前仍可使用
- 每個官方帳號的圖文選單各自開關。移除官方帳號之前，請先關閉，否則它會留在 LINE

### 更換回覆的 agent

有多個 agent 時，在主控台的「設定 → LINE → 回覆的 agent」選擇由哪一個回覆；有多個官方帳號時，先選擇帳號。不需要重新配對。更換會停止原本的工作並開始新的對話，新 agent 的第一則回覆會說明這件事。在聊天室中無法更換。

LINE 的免費回覆有時限，所以執行超過約 50 秒時，會先收到「查看結果」按鈕，點一下就能取得結果。等待時，手機會顯示處理中的動畫，LINE 電腦版沒有。想要自動收到結果，可以在「設定 → LINE → 主動通知」開啟，但會消耗官方帳號的訊息額度。

目前只支援一對一聊天與文字訊息。

## 多個官方帳號

想同時使用多個 agent 時，為每個 agent 準備一個官方帳號，在 LINE 就會是不同的聊天室。

1. 依前面的步驟建立另一個官方帳號，並取得它的憑證。
2. 在主控台的「設定 → LINE」按「新增官方帳號」，填入憑證並選擇 agent。
3. 在它的頁面產生配對碼，從你的 LINE 傳給**這個**官方帳號。每個帳號都要配對一次。

不同官方帳號的工作會同時執行，不會互相等待；同一個官方帳號仍然一次執行一個，其餘排隊。`/new`、`/stop`、`/status` 只影響所在的聊天室。

- **用量額度是共用的。** 使用同一個平台的 agent 都計入你的同一份訂閱，同時執行會更快用完。
- **兩個帳號的工作目錄相同或互相包含時，可能同時修改相同的檔案。** 主控台會提醒，但不會阻止。建議使用不同的資料夾。
- 所有帳號共用一個公開網址，路徑不同。臨時網址每次改變時，每個帳號都要重新更新 LINE，因此建議使用固定網址。只需要轉送整個網址，不需要為每個帳號另外設定。
- 更新憑證時只能填入同一個官方帳號的憑證。

### 移除官方帳號

在帳號的頁面按「移除…」。它的工作會停止，這台電腦上的憑證、配對、對話與還沒查看的結果會刪除；過去的紀錄會保留。其他帳號不受影響。

homepigeon 不會變更 LINE 上的設定，請自行處理：

1. 啟用過圖文選單時，**在移除帳號之前**先關閉
2. 到 LINE Developers Console 關閉「Use webhook」，或改用其他網址。在那之前，LINE 送來的訊息會被拒絕
3. 撤銷不再使用的 Channel access token
