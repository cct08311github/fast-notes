# 發佈 FastNotes

做法比照 FastPdf：合併到 `main` 後，由 GitHub Actions 發佈通過檢查的同一份檔案，不在自己的電腦打包或上傳。

## 什麼時候會發佈

下列條件都成立才會自動發佈：

1. 提交已進 `main`，而且`ci.yml` 的 `check` 與 `supply-chain` 通過。
2. `tools/release-notes.md` 的第一行是 `## A.B.C.D`，和程式版本（`.cargo/config.toml` 的 `FAST_VERSION`）相同。後面可以加一個全形空格和標題。
3. 這個版本還沒發佈過。

第一行是 `## 尚未發佈` 時，合併不會發佈任何東西。寫成其他內容，或版本號不一致，打包或檢查就會失敗。

**把第一行改成版本號，就等於決定發佈。** 自動流程不會檢查審查結果，也不知道使用者是否同意，所以要先完成下面的步驟。

## 版本號

版本號有四碼：`主版本.大功能.小功能或改進.修正`。

| 哪一碼 | 什麼時候進 |
|---|---|
| 第一碼 | 整體改版，或資料、操作和舊版不相容。要使用者同意 |
| 第二碼 | 新增一項完整的大功能 |
| 第三碼 | 小功能，或改進現有功能 |
| 第四碼 | 只修正問題（含安全與效能），沒有新功能 |

一次發佈只看最大的那一項，只進一次，後面的碼歸零。變更累積成一批再發佈，測試版不進號。每碼是 0 到 65535，不補零。

## 步驟

1. 完成該版的功能、測試和 Windows 檢查。
2. 依 [AGENTS.md](../AGENTS.md) 完成全版 `ai-review`（含安全審查）並核對收據。
3. 更新程式版本（`.cargo/config.toml` 寫四碼，`Cargo.toml` 和 `Cargo.lock` 寫前三碼），把 `tools/release-notes.md` 的第一行改成 `## A.B.C.D　標題`，下面寫給使用者看的變更、更新方式和已知限制。這次修改也要在審查與檢查的範圍內。
   發佈的 PR 不可修改 `.github/workflows/`，否則 GitHub 可能拒絕建立版本。流程要改時，先以 `## 尚未發佈` 另外合併。
4. 取得使用者對這個版本的發佈同意，再合併到 `main`。發佈完成前不要再合併其他變更。
5. 發佈後下載一次，核對指紋和來源：

   ```powershell
   Get-FileHash FastNotes-A.B.C.D-win-x64.zip -Algorithm SHA256
   gh attestation verify FastNotes-A.B.C.D-win-x64.zip --repo cct08311github/fast-notes
   ```

6. 開始下一版時，把第一行改回 `## 尚未發佈`。

## 發佈的內容

`FastNotes-A.B.C.D-win-x64.zip` 和 `.zip.sha256`，由 `tools/pack.py` 製作，附 GitHub 的來源證明。檢查時的同一份檔案在成品 `FastNotes-win-x64`。程式沒有數位簽章。

## 失敗時

- 檢查不穩定而失敗時，先查明原因，再重跑失敗的工作。已發佈的版本不會重複發佈。
- 出現「There is a draft」或「The tag … exists」，代表前一次發佈做到一半。先看清楚草稿或 tag 的內容，刪除前要問使用者。
- 已發佈的版本不更換檔案。有問題就修正並發佈新的版本號。

## 這個工具要注意的事

- 下載版用 `cargo build --locked --release -p fastnotes-app --bin fastnotes` 另行建置。只打包 `target/release/fastnotes.exe`，符號檔用同次建置的 `fastnotes.pdb`。Windows 檢查會直接測試 ZIP 內的程式，帶入試作參數應以代碼 2 結束，且不寫出檔案。
- [畫面試作](screen-trial.md)的 `fastnotes-trial.exe` 使用獨立的 `trial` 功能，僅供測試。兩次建置均不得啟用 `test-hooks`。
- 正式版一定要有 `tools/使用說明.txt`，缺少時打包會失敗。功能有變時一起更新。
- PR 只貼 `check` 時不會打包。改了版本說明的標題，要貼 `check-release` 或手動執行 `ci.yml` 才檢查得到。
- 相依套件或工具鏈有變動時，執行 `cargo fetch --locked` 和 `python3 tools/licences.py` 更新 `THIRD-PARTY-LICENSES.txt`。
