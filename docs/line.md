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
| 臨時網址（quick tunnel） | 試用 | 不需要帳號。每次啟動都會改變，homepigeon 會自動更新 LINE；Cloudflare 不保證可用 |
| 自己的 Cloudflare Tunnel | 長期使用 | 需要 Cloudflare 帳號與已加入 Cloudflare 的網域 |
| 自備網址 | 已有反向代理 | 轉送到 `http://127.0.0.1:47381` |

### 自己的 Cloudflare Tunnel

1. 在 Cloudflare dashboard 的 **Networking → Tunnels** 建立新的 tunnel。不要沿用其他用途的 tunnel。
2. 複製畫面上的安裝指令，但**不要執行**。整段貼到主控台即可，homepigeon 會取出其中的 token。
3. 在 tunnel 的 **Routes** 新增 **Published application**：選擇 subdomain 與網域，Path 留空，Service URL 填 `http://127.0.0.1:47381`。
4. 這個網址不要加上 Cloudflare Access，否則 LINE 會被擋住。

## 4. 配對

在主控台產生配對碼，從你的 LINE 傳給官方帳號。之後只有這個 LINE 帳號能使用，其他人的訊息會被忽略。

## 使用

| 傳送 | 作用 |
|---|---|
| 任何文字 | 交給目前負責回覆的 agent |
| `/new` | 開始新的對話 |
| `/stop` | 停止目前的工作 |
| `/status` | 查看狀態，以及由哪一個 agent 回覆 |

### 聊天室選單

不想打指令的話，可以在主控台的「設定 → 聊天室選單」啟用選單。聊天室下方會出現**新對話**、**停止**、**狀態**三個按鈕，效果和上表的指令相同。

- 選單只在手機顯示，LINE 電腦版沒有。變更後要重新開啟聊天室，可能需要一分鐘
- 開啟聊天室的人都看得到選單，但只有配對的帳號按了才有作用
- 官方帳號已有其他選單時，主控台會先詢問。homepigeon 不會刪除別人的選單
- **用 LINE Official Account Manager 建立的選單，homepigeon 可能查不到。** 啟用後會改為顯示 homepigeon 的選單；依 LINE 的顯示順序，移除後原本的會再出現
- 升級後如果選單有新版，要在同一個頁面按「更新選單」。舊選單在那之前仍可使用
- 改用另一個官方帳號之前，請先移除選單，否則它會留在原本的帳號

### 更換回覆的 agent

有多個 agent 時，在主控台的「設定 → LINE 官方帳號」選擇由哪一個回覆，不需要重新配對。更換會停止原本的工作並開始新的對話，新 agent 的第一則回覆會說明這件事。在聊天室中無法更換。

LINE 的免費回覆有時限，所以執行超過約 50 秒時，會先收到「查看結果」按鈕，點一下就能取得結果。想要自動收到結果，可以在設定開啟主動通知，但會消耗官方帳號的訊息額度。

目前只支援一對一聊天與文字訊息。
