# FastNotes 交接

**接力棒：** 進行中，Codex，2027-01-01 21:15 +08:00。[#11 登記](https://github.com/cct08311github/fast-notes/issues/11#issuecomment-8281802505)，工作分支 `codex/11-library-stalls`。由已發佈 0.1.0.1 的主線 `08d89b4` 接手，僅處理大型筆記庫的視窗停頓。

## 0.1.0.1 修補範圍

- 從 `b25a6f2` 接手，整合 `5ca9b7a`。#15 修正連結資料夾提示、原庫無法辨識版本時的處理與主密碼變更說明。資料夾為連結時不提供救援或還原。不要覆寫、刪除或合併使用者原檔。未改筆記庫格式。
- #4 救援和整庫還原已合併。#8 [PR #18](https://github.com/cct08311github/fast-notes/pull/18) 修正備份、附件、復原、同步、匯回與工作顯示。#10 [PR #19](https://github.com/cct08311github/fast-notes/pull/19) 將試作與量測移至獨立程式。下載版不接受測試參數。
- 本批依授權在台北時間 2027-01-03 16:00 前暫免 ai-review 全版和差異審查，未審部分未列通過。沿用獨立 Code Review、安全檢查及完整驗收。限本次既有問題修補，合併及發佈依 [AGENTS.md](../AGENTS.md) 和 [release.md](release.md) 辦理。
- #15 應以同步後的提交驗證 Windows、Linux、還原案例、量測與封裝。結果見本票 PR。合併會觸發發佈，須再核對主線、下載檔、摘要及出處證明。以 GitHub 實際版本為準。

## 下一步

- #15 交付後再接 #11。大型筆記庫整理、整批匯入等仍可能讓視窗停頓，需另驗中斷、關閉和資料完整性。新功能暫緩。
- #13 實機項目仍待驗證，包含強制關機、共用資料夾、睡眠鎖定、拖放、Word、Excel 和注音組字。1.0 正式試用與發佈前仍須完成全版審查及實機驗收。
- 全版再審前確認 `docs/templates/` 三份 Word 範本的送審範圍、`docs/screens/` 兩張圖的逐檔清單和雜湊。原有未完成紀錄與待辦見[前次交接](https://github.com/cct08311github/fast-notes/blob/5ca9b7af73a489efb83cfbacd3076151388a260d/docs/HANDOFF.md)及 [history.md](history.md)。舊收據不能代替新版本。

## 注意

- [還原規則](format.md)第 9 節與[救援規格](rescue.md)。改動 `place.rs` 要保留逐一中斷每次改名的測試。用 `FASTNOTES_ROUNDS` 增加長測次數。試用版搬移後不可用舊試用版開啟同一份筆記庫。
- Wine 有既知的救援與文字點選失敗，無法完整顯示中文和工作連結。分列 Wine 與原生 Windows 結果。
- 錯誤以 `desk::note` 記一次，不記內容、檔名或路徑。磁碟錯誤由 `disk_failed` 或 `place::failed` 記錄，當機由 `win/crash.rs` 處理，不呼叫 `fast_log::catch_crashes`。
- 報告修改沿用（`crates/work/src/report/changes.rs`）保持暫停，不刪除或啟用。完整範圍與既有風險沿用前次交接。共用通訊未接好前不列入 `--capabilities`。
