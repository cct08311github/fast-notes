# FastNotes 交接

**接力棒：** 進行中：Codex（2026-12-29 07:46 UTC+8）。Issue #4 工作分支 `codex/4-damaged-vault-rescue`，目標 `main`。試用回報優先。

**禁止發佈。** PR #1、#3 已合併，舊分支已刪。主線 `0a4320b` 尚未審完全版。發佈前須補審全部程式碼及安全，修正後複查通過。合併前核對最新提交的 ai-review 變更收據、`check (windows-latest)` 和 `public-check`。

## 損壞檔案救援

- [規格與驗收](rescue.md)。在解鎖頁選「救援到新庫」，用原主密碼或復原金鑰驗證。原庫唯讀，新庫標示未驗證，重啟後選「開啟救援庫」。同名目錄不覆用。
- `24b8db5` 的 CI 52465366203 通過，Windows 1,104 項、Ubuntu 1,030 項。本機 1,028 項通過，另驗兩次開庫逐步中斷及新庫寫入的 36 次模擬故障。已驗救援畫面及縮放。比對原檔須在獨占鎖外讀取。未跑 Wine，未合併。審查進度見 Issue #4。

## 審查與待確認

- 全版補審前先解決 `docs/templates/` 三份 Word 範本（會議紀錄、週報、月報）無法送審的問題。逐檔驗證 `docs/screens/` 兩張圖並取得清單與雜湊的明確確認。
- 先確認全版範圍與額度。`62e482c` 至 `6ec22c2` 的 16 段收據只涵蓋該批修正。已接受的極低風險見下方 Markdown 匯入說明。詳見 [history.md](history.md)。

## 現況

- 規格見 [AGENTS.md](../AGENTS.md)。入口在 `crates/app/src/desk.rs`、`win/frame.rs` 及 `win/frame/`。
- 試用版 CI 52303774718（`6ec22c2`，與主線只差本文件）不含救援。`symbols` 的 `fastnotes-trial.exe` 未簽章，保留到 2027-03-28。Wine 的 `window` 有 5 項文字點選測試失敗，Windows 通過。
- 錯誤在說明處用 `desk::note("階段", kind)` 記一次，不記內容、檔名或路徑。`Io` 由 vault 的 `disk_failed` 或 `place::failed` 記錄。當機由 `win/crash.rs` 處理，不可呼叫 `fast_log::catch_crashes`。

## 後續工作

- `fast-protocol`（fast-common 的 `protocol/SPEC.md`，見 history.md「其他」）接好前不列入 `--capabilities`。
- 假磁碟測試（storage-tests.md 第 2 節）、網路磁碟與同步資料夾偵測。
- 真機測試強制關機、共用資料夾、鎖定睡眠、拖放、Word、Excel 匯出檔、注音組字中以滑鼠按「記下」或在「新增工作」按 Ctrl+1／2。
- 內文圖片、PDF 與圖片文字等待隔離讀取測試結果。正式版前處理 `--measure`、`--png`、`--trial`，確認 `supply-chain`（`deny.toml` 有一項附理由的例外）。1.0 完整且通過全版 ai-review 後才邀請正式試用。

## 還沒做

- 無人持有的附件缺「不再等」。讀不出共同祖先時每次同步都重算。
- 備份附件讀取失敗的提示在解鎖後消失，缺團隊空間的提示會保留。
- Markdown 檔頭清單若先有未閉合單引號（`'90s`），後有以跳脫引號開頭且含逗號的單引號名稱，名稱會被逗號切開。`import/markdown.rs` 的 `separated` 沿用舊結果時未檢查下一字是否引號。內文與原檔不受影響。
- 標籤同時改名缺選擇畫面。舊共用空間、`before-restore-…`、團隊附件不自動清理。
- 標題下的警告和解鎖頁的說明在最小視窗、三類都滿三項時仍可能放不下。
- 中止備份尚未釋鎖時誤報「另一台電腦正在備份」，十分鐘後重試。檔案伺服器鎖未實測。
- 整理、匯出、匯入解析與加入大附件仍在視窗執行緒，大庫停頓未量測。
- 無代號的新工作通知不能標已讀。歷史報告用目前狀態算。
- 報告修改的沿用（`report/changes.rs`）、通知、本週改期、會議系列等查詢還沒接上畫面。
- 只有自己一人、最新那份備份清單認證失敗時，畫面說有缺損，要自己選較早一份。

## 注意

- 逐一中斷磁碟動作的長測試平常只抽一部分，`FASTNOTES_ROUNDS` 才全跑。
- Wine 畫不出含工作或連結的本文，輸入框中文是方塊；以 Windows 檢查的圖為準。
