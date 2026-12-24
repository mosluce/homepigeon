# macOS 簽章與公證

給發佈版本的人看。`Release` workflow 在設定好下列 secrets 後，會自動以 Developer ID 簽章、送 Apple 公證，並確認系統接受。沒有 `MACOS_CERTIFICATE` 時只會警告，並產生沒有憑證的 ad-hoc 版本。

## 需要準備

1. **Developer ID Application 憑證**。由 Apple Developer 團隊的 Account Holder 建立（Xcode → Settings → Accounts → Manage Certificates，或開發者網站）。`Apple Development` 與 `Apple Distribution` 不能用在網站下載的程式。
2. 在「鑰匙圈存取」把憑證**連同私密金鑰**匯出成 `.p12`，並設定密碼。
3. **App Store Connect 的團隊 API 金鑰**（使用者與存取權限 → 整合），須與憑證屬於同一個團隊。`.p8` 只能下載一次。

使用者會在系統資訊中看到憑證的團隊名稱。之後更換團隊時，macOS 會再次詢問鑰匙圈與檔案的權限。

## Secrets

```sh
base64 -i certificate.p12 | gh secret set MACOS_CERTIFICATE
gh secret set MACOS_CERTIFICATE_PASSWORD      # 輸入 .p12 的密碼
gh secret set NOTARY_KEY < AuthKey_XXXX.p8
gh secret set NOTARY_KEY_ID
gh secret set NOTARY_ISSUER_ID
```

不要把 `.p12` 或 `.p8` 放進 repository。

## 確認

先手動執行 `Release` workflow（不會建立 release），再下載 artifact 檢查：

```sh
spctl --assess --verbose --type open --context context:primary-signature homepigeon-*.dmg
# 應顯示 accepted、source=Notarized Developer ID
```

第一個簽章的版本發佈前，更新 `docs/install.md`、`packaging/release-notes.md` 中「沒有程式碼簽章」與「強制打開」的說明（Windows 仍沒有簽章），並寫進 `CHANGELOG.md`。
