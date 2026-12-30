# FastNotes：給開發代理的說明

Codex 直接讀這份檔案；Claude Code 經由 `CLAUDE.md` 讀同一份。只改這裡，不要在 `CLAUDE.md` 另外寫規則。

> **這是公開儲存庫。** 程式、提交、PR、測試輸出與文件任何人都看得到。不可出現公司名稱、個人資料、使用者電腦的細節或內部路徑，也不可寫出未修正的安全問題。

離線筆記與部門工作管理，Windows 專用。Rust：`crates/core`（文字語法）、`crates/edit`（編輯模型，不含畫面）、`crates/work`（工作管理）、`crates/vault`（加密筆記庫）、`crates/note`（存進筆記庫的物件內容，以及畫面使用的個人庫 `Library`）、`crates/team`（團隊同步的檔案與接收判斷，不碰磁碟）、`crates/app`（Windows 畫面）。核心禁用 `unsafe`。

**主責：** Codex（2026-12-29 起）

**工作分支：** `codex/4-damaged-vault-rescue`（Issue #4，目標 `main`）

**現況與下一步：** [docs/HANDOFF.md](docs/HANDOFF.md)

## 建置與測試

- `cargo fmt --all --check`、`cargo clippy --locked --workspace --all-targets -- -D warnings`、`cargo test --locked --workspace`（Linux 與 Windows 都可）。
- `scripts/wine-test.sh`：在 Linux 用 Wine 測主視窗。
- 隨機測試用環境變數 `FASTNOTES_ROUNDS` 加大次數，搭配 `--release`。
- 量測：`cargo run --release -p fastnotes-core --example syntax_speed`、`-p fastnotes-edit --example edit_speed`、`-p fastnotes-work --example query_speed`；筆記庫另需 `cargo run --release --config profile.release.debug-assertions=true -p fastnotes-note --example library_speed`。
- `cargo deny check` 在 2026-12-25 用 0.19.4 跑過並通過；只能經代理連線時，要在 `deny.toml` 的副本加 `git-fetch-with-cli = true`。CI 的 `supply-chain` job 用同一版檢查，和 `check` 在相同時機執行。

先讀的文件：[計畫](docs/plan.md)、`docs/work.md`（工作管理規則）、`docs/note-syntax.md`（文字語法）、`docs/format.md`（加密格式）、`docs/team.md`（團隊共用）、`docs/team-format.md`（同步檔案格式）、`docs/exports.md`（匯出）、`docs/screen-trial.md`（畫面試作）。`docs/storage-tests.md` 是測試設計，不是結果。

## 這個儲存庫要注意的事

- **合併到 `main` 時，若 `tools/release-notes.md` 的第一行寫了還沒發佈的版本號，會自動發佈。** 平常保持 `## 尚未發佈`。改成版本號前要先完成全版審查並取得使用者同意，步驟見 [docs/release.md](docs/release.md)。
- 工作分支推送只觸發公開檢查。`ci.yml` 在推送至 `main` 或以 `workflow_dispatch` 指定分支時跑全部檢查。PR 貼 `check` 跑 Windows 測試及供應鏈檢查，貼 `check-release` 跑全部。重跑同一標籤時先移除再貼上。
  - 試用程式只由全部檢查（含 `check-release`）產生，放在 `symbols`。Windows 全部檢查可能超過 20 分鐘，時限 40 分鐘。
  - 先用 `gh pr view <編號> --json headRefOid` 確認 PR 已指到新提交再貼標籤。手動執行用 `gh workflow run ci.yml --ref <分支>`，核對執行的提交。
  - 一段功能做完，而且 Linux 測試、兩個目標的 clippy（`--target x86_64-pc-windows-gnu`）與 Wine 都通過，才貼一次 `check`。連續兩次失敗就先在本機查原因。
  - 合併前先取得 ai-review 變更收據，確認最新提交通過 GitHub 分支規則列出的必要檢查（目前為 `check (windows-latest)`、`public-check`）。發佈的提交一定要通過 `check-release` 及全版審查。
  - 提交訊息不要寫 `[skip ci]`：最新提交有這幾個字時，貼標籤也不會執行。
- 「今天」一律由參數傳入，程式不自己取時間；查詢只用 `NoteWork::read` 的結果。
- 欄位只經 `Editor::apply` 修改；外來文字先用 `crates/core` 的 escape。
- 畫面存取個人庫只經 `Library`；它先寫入磁碟，成功後才更新顯示、搜尋與工作清單。
- 團隊快照更新筆記時，要連同已驗證的作者一起換掉。
- `.gitattributes` 的 LF 設定不可拿掉。
- `Editor::text()` 不含組字中的文字；存檔或關閉前要先結束組字。
- 行尾欄位是保護區，只能用專用動作修改。
- `TeamSnapshot` 的作者必須由呼叫端先驗過簽章。
- 個人庫與團隊快照刻意用不同型別，不可為了方便合併。
- 真實的工作內容不可放進儲存庫，換成代稱也不行。`docs/fixtures/week-report.json` 是完全自造的。

## 接力規則（八個儲存庫相同）

Claude 與 Codex 輪流開發，只靠儲存庫內容交接；沒推上 GitHub 就等於沒做。使用者說「接手」或「交棒」，或第一次在這裡開工時，先讀 [docs/relay.md](docs/relay.md) 並照步驟做。平常記住：

- 先看工作分支 `docs/HANDOFF.md` 的「接力棒」。寫著對方進行中，就不要在這個分支提交。
- 推送前要啟用檢查：`git config core.hooksPath .githooks`。被擋下時改掉那個提交，不可用 `--no-verify` 跳過。
- 小步提交並推送。不強制推送，不改寫已推送的歷史，不刪對方的分支。
- 任何一方都不可自行發佈。
- `docs/HANDOFF.md` 只寫現況、下一步與待確認，目標 4 KB 內；歷程放別的檔案。

## 審查與交付（七個工具相同）

使用者 2026-12-29 訂的規則，和其他段落衝突時以這裡為準。分類、收據與送審的細節看共用 `ai-review` 技能的最新說明。

1. **順序：** 本機測試與自審 → Code Review → 安全檢查 → `ai-review` → 交付。Code Review 由沒參與撰寫的審查者做，沒通過不送審。只有程式變更需要 Code Review，純文件不用。
2. **每個發現先對照程式查證，再分三類：**
   - 必修：屬實，而且是中風險以上、可能遺失資料或憑證外洩。修完才能往下走。
   - 低風險：屬實，影響低或極低。送審前發現的直接修。送審後才發現而且只剩這類時，不為它多送一輪，列一份編號清單（標明哪些涉及安全）讓使用者一次決定。
   - 不擋交付：查證不成立、純建議，或與本次變更無關的既有問題。記一句理由就好。既有問題若是中風險以上的安全漏洞、可能遺失資料或憑證外洩，仍算必修。
3. **最多三輪：** 一輪的意見收齊、一次修完，才送下一輪。第三輪仍有必修，或同一問題修了兩次仍是必修，就停下來問使用者。不可調低分類來過關。
4. **合併和發佈前先問使用者。** 審查通過不等於同意。以前同意過的版本，動手前也再問一次。
5. **發佈前的全版審查不減：** 每個正式版本的全部程式碼（含安全審查）都要以 `ai-review` 審過，由哪一層模型審都算。撰寫方自己檢查不算。記錄審查方、涵蓋的提交與結果。還沒通過時，在交接文件標明「待審」，不可發佈。
6. **不外送**機密、憑證、個資或客戶資料。
7. **完成後先說結論，** 再說測試結果、審查結果、送了幾輪，以及還沒完成的事。

開 PR（含草稿）、轉成可審查、合併與發佈前，都要有該差異的有效審查收據。

## 使用者的長期規則（八個儲存庫相同）

- 用繁體中文回覆使用者。複雜工作先給步驟計畫；交付前自我檢查並修正。
- 安全是必要條件，做不到就不交付該功能。不說「沒有弱點」，只說通過哪些測試、還剩什麼風險。
- 直接推進，不逐步請使用者確認。只有安全或資料損壞問題、不可復原的動作、只有使用者能做的事才打擾。
- 功能完整、介面精緻，而且審查完成後，才請使用者測試一次，並附一份短清單。
- 架構保持簡潔：每件功能只有一個負責的工具，共用的放 `fast-common`，不重複做，也不預先做用不到的抽象。
- 速度要用實測數字，並附上環境；沒有同機比較前，不說比某軟體快幾倍。
- 回報完成前要實際驗證：照本檔「建置與測試」跑過，回報寫出跑了哪些指令與各自的結果。只能在 Windows 檢查的項目還沒跑時，寫「未在 Windows 驗證」，不可寫成完成。
- 現況要實際去查（儲存庫、PR、檢查結果、交接文件），不憑記憶。判斷失準時，先確認缺了什麼資訊，並寫出來。
- 有量化目標時，自己量測、修改、再量測，直到達標；達不到時寫明差多少、卡在哪裡。
- 不因為困難就縮小範圍。先做完整的版本；確實做不到時，說明卡在哪裡、缺什麼，不可默默交付縮小後的版本。
- 發現重複出現的維護工作（不穩定的測試、沒用到的程式、過期的文件、變慢的檢查），主動向使用者提出改成定期執行。
- 使用者的任務通常只有一句：目標、依據、徹底程度、頻率（例行工作才有）。收到後照本節的規則直接進行，不回頭問步驟。
- PR 說明與提交訊息不寫使用者的名字或電子郵件。提交用 GitHub 的 noreply 信箱。
- 公司名稱、個人資料、主機位址、帳號、密碼、使用者貼過的工作內容，任何儲存庫都不可放。測試資料一律自造。
- 所有操作都在專案目錄內，不用系統的暫存目錄。工具鏈與暫存放在不提交的 `.work/` 或 `artifacts/`。
- 下列動作要先得到使用者同意：合併、發佈、改變儲存庫的公開狀態或規則、建立或更換金鑰。

## 全家桶

八個儲存庫都是公開的。整體設計、各工具的內容與計畫在 fast-hub 的 `docs/suite.md` 與 `docs/plans/`。溝通格式只以 fast-common 的 `protocol/SPEC.md` 為準。
