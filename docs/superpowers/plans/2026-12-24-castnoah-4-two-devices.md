# CastNoah ขั้นที่ 4: ใช้หลายเครื่องพร้อมกัน และต่อใหม่เอง

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** แสดงภาพบนอุปกรณ์สองเครื่องพร้อมกัน แต่ละเครื่องเลือกแบบของตัวเอง และเมื่อสายหลุดแล้วเสียบกลับ ให้แสดงต่อเอง

**Architecture:** `Session` แยกต่ออุปกรณ์อยู่แล้ว (พอร์ต, token, ตัวจับภาพ, ตัวเข้ารหัส, จอสัมผัสจำลอง) ที่จำกัดไว้เครื่องเดียวคือ `ui::App::active` จึงเปลี่ยนเป็นรายการ ส่วน `vdd` ต้องรู้ว่าจอเสมือนใดเป็นของโปรแกรมนี้เอง การต่อใหม่ตัดสินใจใน `ui` โดยใช้รายชื่ออุปกรณ์ที่สแกนทุก 2 วินาทีอยู่แล้ว

**Tech Stack:** เหมือนขั้นที่ 1 ถึง 3 ไม่เพิ่มไลบรารี

**Spec:** `docs/superpowers/specs/2026-12-23-castnoah-design.md` ("แต่ละเครื่องเลือกได้ว่าเป็นจอเสริมหรือแสดงซ้ำจอหลัก และใช้พร้อมกันได้", "ถอดสายแล้วหยุดเอง เสียบใหม่แล้วต่อเอง")

## Global Constraints

- ข้อความที่ผู้ใช้เห็นเป็นภาษาไทย
- ห้าม `adb kill-server`, `reconnect`, `reverse --remove-all`; `tcp:8765` บน OPPO เป็นของผู้ใช้
- test ที่เพิ่มจอเสมือนใช้ `#[ignore]` และรันใต้ตัวเฝ้าดู `DwmFlush` เท่านั้น
- `cargo clippy --all-targets -- -D warnings` และ `cargo fmt --check` ต้องผ่านก่อน commit ทุกครั้ง

## Review Focus

1. ผู้ใช้กด "หยุด" แล้วถอดสายและเสียบใหม่: ต้องไม่แสดงเอง
2. ผู้ใช้ปิดแอปบนอุปกรณ์เอง: ต้องไม่เปิดกลับมา
3. สายหลวม หลุดและติดซ้ำ ๆ: ต้องไม่ต่อใหม่ไม่รู้จบ
4. ปิดหน้าต่างขณะแสดงสองเครื่อง: ต้องรอให้จบทั้งสองก่อนปิด
5. กด "ปรับให้พอดีจอ" ขณะอีกเครื่องใช้จอเสริม: ไดรเวอร์เริ่มใหม่จะทำให้จอของอีกเครื่องหาย ต้องกดไม่ได้

---

### Task 1: หน้าต่างหลักรองรับหลาย session

**Files:** Modify `crates/host/src/ui.rs` (รวม test ในไฟล์เดียวกัน)

**Interfaces:**
- `App::active: Vec<Active>` ไม่เกินหนึ่งรายการต่อ `serial`
- `Roster::rows(&self, busy: &[&Device]) -> Vec<Row>`
- `fn can_start(serial: &str, mode: ScreenMode, others: &[(&str, ScreenMode, bool)]) -> bool` โดย `bool` คือกำลังปรับขนาดจอ: เท็จถ้าเครื่องนี้มีรายการอยู่แล้ว หรือเป็น `Extend` ขณะมีเครื่องใดกำลังปรับขนาด
- `fn can_fit(serial: &str, others: &[(&str, ScreenMode, bool)]) -> bool`: เท็จถ้ามีเครื่องอื่นเป็น `Extend` หรือกำลังปรับขนาด

- [ ] **Step 1: เขียน test** `two_devices_can_run_at_once`, `a_device_runs_only_once`, `no_extended_display_starts_while_the_driver_restarts`, `the_display_cannot_be_fitted_while_another_device_extends`, `keeps_every_busy_device_that_adb_no_longer_lists`
- [ ] **Step 2:** รันแล้วต้องล้ม
- [ ] **Step 3:** เปลี่ยน `active` เป็น `Vec` ใน `start`, `stop(serial)`, `act`, `watch_session`, `finish_fit`, `view`, `logic` เมื่อปรับขนาดไม่ได้เพราะอีกเครื่อง ให้แสดง "หยุดจอเสริมของอีกเครื่องก่อน จึงจะปรับให้พอดีจอได้" แทนปุ่ม
- [ ] **Step 4:** test ผ่าน แล้ว commit

### Task 2: จอเสมือนสองจอจากโปรแกรมเดียว

**Files:** Modify `crates/host/src/vdd.rs`; Test ในไฟล์เดียวกัน

**Interfaces:**
- `static OWN: Mutex<Vec<Target>>` จอที่โปรแกรมนี้เพิ่มและยังไม่ได้ถอด
- `VirtualDisplay::add` ทำทีละครั้งทั้งโปรแกรม (ล็อกที่เลิกรอได้เมื่อ `Patience` หมด)

- [ ] **Step 1: เขียน test** `adding_waits_only_for_displays_of_other_programs` (ไม่ใช้จอจริง) และ live test `two_displays_at_once`: เพิ่มสองจอ, ขนาดต่างกันได้, ถอดจอแรกแล้วจอที่สองยังอยู่ขนาดเดิม
- [ ] **Step 2:** รันแล้วต้องล้ม
- [ ] **Step 3:** `wait_for_unused_displays` ไม่นับจอใน `OWN`; เรียก `choose_primary_gpu` เฉพาะเมื่อ `OWN` ว่าง
- [ ] **Step 4:** test ผ่าน แล้ว commit

### Task 3: ต่อใหม่เองเมื่อเสียบสายกลับ

**Files:** Modify `crates/host/src/session.rs`, `crates/host/src/ui.rs`

**Interfaces:**
- `Session::unplugged(&self) -> bool`: จริงเมื่อ session จบเพราะอุปกรณ์หายจาก `adb` (กรณีเดียวกับข้อความ "อุปกรณ์หลุดจากการเชื่อมต่อ")
- `struct Resume { device: Device, since: Instant, seen_gone: bool }` และ `Resume::is_due(&mut self, listed: &[Device], now: Instant) -> bool`: จริงเมื่ออุปกรณ์กลับมาเป็น `Ready` หลังเคยหายไปจากรายชื่อ หรือยังเป็น `Ready` เมื่อผ่านไป 3 วินาที (สายหลุดสั้นกว่ารอบสแกน)
- ต่อเองไม่เกิน 3 ครั้งใน 60 วินาทีต่อเครื่อง

- [ ] **Step 1: เขียน test** `resumes_when_the_device_is_back`, `resumes_after_a_gap_that_no_scan_saw`, `does_not_resume_from_a_list_that_is_out_of_date`, `waits_until_debugging_is_allowed`, `a_loose_cable_does_not_go_on_for_ever`, `stopping_ends_the_wait` และใน `session.rs` ว่าแอปที่ถูกปิดไม่นับเป็น `unplugged`
- [ ] **Step 2:** รันแล้วต้องล้ม
- [ ] **Step 3:** ระหว่างรอ แถวแสดง "สายหลุด เสียบกลับแล้วจะแสดงต่อเอง" พร้อมปุ่ม "หยุด" เพื่อเลิกรอ
- [ ] **Step 4:** test ผ่าน แล้ว commit

### Task 4: ลองกับเครื่องจริงและเอกสาร

- [ ] วัด fps และความหน่วง 20 วินาทีเมื่อแสดงสองเครื่องพร้อมกัน เทียบกับเครื่องเดียว: ซ้ำ+ซ้ำ, เสริม+ซ้ำ, เสริม+เสริม
- [ ] แตะสองเครื่องพร้อมกันด้วย `adb shell input`: ตำแหน่งไม่สลับเครื่อง
- [ ] ถอดสายจริงต้องให้ผู้ใช้ทำ บันทึกว่ายังไม่ได้ทดสอบจนกว่าผู้ใช้จะลอง
- [ ] แก้ README (หัวข้อวิธีใช้ และข้อจำกัด "ถอดสายแล้วเสียบใหม่ต้องกด เริ่ม เอง"), เขียน `docs/superpowers/2026-12-24-castnoah-4-decisions.md`, `cargo xtask dist`
