# CastNoah ขั้นที่ 2: จอเสริม: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** เลือกได้ว่าอุปกรณ์จะแสดงซ้ำจอหลัก หรือเป็นจอเสริมที่ลากหน้าต่างไปวางได้ โดยภาพเต็มจออุปกรณ์

**Architecture:** เมื่อเริ่มแบบจอเสริม โปรแกรมสั่งไดรเวอร์ Parsec VDD ให้สร้างจอเสมือน ตั้งขนาดและแนวให้ตรงกับหน้าต่างบนอุปกรณ์ แล้วใช้ตัวจับภาพและตัวเข้ารหัสเดิมกับจอนั้น จอเสมือนอยู่ได้ด้วยสัญญาณที่โปรแกรมส่งทุก 100 ms ถ้าโปรแกรมหยุดหรือล่ม ไดรเวอร์เอาจอออกเอง

**Tech Stack:** เหมือนขั้นที่ 1 และ Parsec Virtual Display Driver 0.45.0.0 (ติดตั้งในเครื่องผู้ใช้แล้ว)

**Spec:** `docs/superpowers/specs/2026-12-23-castnoah-design.md`

## Global Constraints

- เขียนด้วย Rust ทั้งสองฝั่ง ไม่มีไฟล์ Java/Kotlin; ข้อความที่ผู้ใช้เห็นเป็นภาษาไทย
- ภาพหน้าจอวิ่งผ่านสาย USB เท่านั้น; ใช้ทีละเครื่อง
- ไม่ใส่ไดรเวอร์ Parsec ไว้ใน repo หรือ `dist/` และโปรแกรมไม่ติดตั้งให้เอง
- โปรแกรมปกติไม่ต้องใช้สิทธิ์ผู้ดูแล ขอเฉพาะตอนผู้ใช้กด "ปรับให้พอดีจอ"
- ห้ามเปลี่ยนความละเอียด ตำแหน่ง หรือสถานะจอหลักของจอจริง
- แบบแสดงซ้ำต้องทำงานเหมือนเดิม รวมถึงบนคอมที่ไม่มีไดรเวอร์
- เกณฑ์วัด: เฉลี่ยไม่ต่ำกว่า 55 fps, p95 ไม่เกิน 80 ms, p50 ของ 10 วินาทีท้ายสูงกว่าช่วงแรกไม่เกิน 10 ms ทั้งสองแบบ ทั้ง 2 เครื่อง

## Review Focus

1. โปรแกรมล่มหรือถูกปิดจาก Task Manager: จอเสริมหายใน 3 วินาที หน้าต่างกลับจอหลัก จอหลักไม่เปลี่ยน (Task 1)
2. ไม่มีไดรเวอร์ หรือไดรเวอร์มีปัญหา: บอกว่าต้องทำอะไร และแบบแสดงซ้ำยังใช้ได้ (Task 1, 3)
3. หมุนอุปกรณ์เร็วๆ หลายครั้งระหว่างใช้จอเสริม: จบที่แนวล่าสุด ไม่ค้าง ไม่มีจอเกิน (Task 2)
4. กดเริ่มทันทีหลังหยุด: ไม่มีจอเสมือนค้างซ้อนกัน (Task 1, 2)
5. ผู้ใช้กด No ที่หน้าขอสิทธิ์: จอเสริมยังใช้ได้โดยมีแถบดำ และไม่ถามซ้ำเอง (Task 3)

## ไฟล์

| ไฟล์ | หน้าที่ |
|---|---|
| `crates/host/src/vdd.rs` (ใหม่) | คุยกับไดรเวอร์: หา, เพิ่ม, เอาออก, ส่งสัญญาณ |
| `crates/host/src/displays.rs` (ใหม่) | รายชื่อจอของ Windows, ขยายจอ, ตั้งขนาดและแนว, เลือกโหมด |
| `crates/host/src/capture.rs` | จับภาพจากจอที่ระบุ |
| `crates/host/src/screen.rs` | แหล่งภาพ 2 แบบ: จอหลัก และจอเสริม |
| `crates/host/src/session.rs` | รับแบบที่เลือกตอนเริ่ม |
| `crates/host/src/settings.rs` (ใหม่) | จำแบบที่เลือกของแต่ละเครื่อง |
| `crates/host/src/fit.rs` (ใหม่) | เพิ่มขนาดจอให้ไดรเวอร์ด้วยสิทธิ์ผู้ดูแล |
| `crates/host/src/ui.rs`, `main.rs`, `probe.rs` | ตัวเลือก ปุ่ม และการวัด |
| `crates/android/src/lib.rs` | ซ่อนแถบปุ่มและแถบสถานะ |

---

### Task 1: จอเสมือน

**Files:** Create `crates/host/src/vdd.rs`, `crates/host/src/displays.rs`; tests อยู่ในไฟล์เดียวกัน และ `crates/host/tests/virtual_display.rs`

**Interfaces: Produces**

```rust
// displays.rs
#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Turn { Landscape, Portrait }
pub struct Mode { pub width: u32, pub height: u32 }          // ขนาดก่อนหมุน กว้าง >= สูง
pub fn best_mode(modes: &[Mode], window: (u32, u32)) -> Option<(Mode, Turn)>;
pub struct Display { pub name: String, pub monitor: isize, pub size: (u32, u32), pub origin: (i32, i32), pub primary: bool }
pub fn attached() -> anyhow::Result<Vec<Display>>;

// vdd.rs
pub enum VddError { NotInstalled, NotWorking(String) }        // Display เป็นภาษาไทย
pub struct VirtualDisplay { /* private */ }
impl VirtualDisplay {
    pub fn add() -> anyhow::Result<VirtualDisplay>;           // รอจนขยายจอเสร็จ ไม่เกิน 8 วินาที
    pub fn fit(&self, window: (u32, u32)) -> anyhow::Result<bool>; // true = ตรงขนาดพอดี
    pub fn display(&self) -> anyhow::Result<Display>;
}                                                             // Drop เอาจอออกและรอจนหาย ไม่เกิน 3 วินาที
```

ข้อมูลไดรเวอร์ ทดลองกับ 0.45 บนเครื่องนี้แล้วเฉพาะการเพิ่มจอ ส่งสัญญาณ และขยายจอ ส่วนการเอาจอออกด้วยคำสั่ง เลือก GPU จอแนวตั้ง ขนาดที่เพิ่มเอง และการจับภาพจากจอเสมือน ยังไม่ได้ทดลอง:
- Interface GUID `{00b41627-04c4-429e-a26e-0265cf50c8fa}`, hardware ID `Root\Parsec\VDA`, ชื่อ adapter `Parsec Virtual Display Adapter`, monitor ID มี `PSCCDD0`
- IOCTL, ข้อมูลเข้า 32 ไบต์ ออก 4 ไบต์: เพิ่ม `0x0022e004` (คืนเลขจอ), เอาออก `0x0022a008` (เลขจอเป็น big-endian u16 ที่ 2 ไบต์แรก ตาม `core/parsec-vdd.h` ของ nomi-san/parsec-vdd), ส่งสัญญาณ `0x0022a00c`, เวอร์ชัน `0x0022e010`, เลือก GPU `0x0022a014` (LUID ที่ไบต์ 1 ถึง 8)
- Windows ไม่เปิดใช้จอใหม่ให้เอง (รอ 15 วินาทีแล้วไม่ขึ้น) ต้องเรียก `SetDisplayConfig(SDC_APPLY | SDC_TOPOLOGY_EXTEND)` ถ้ายังไม่ได้แยกเป็นจอของตัวเอง
- ก่อนเพิ่มจอ เลือก GPU ให้เป็นตัวเดียวกับจอหลัก เพื่อให้จับและเข้ารหัสบน GPU เดียวกัน
- จอของเราคือจอที่เพิ่มขึ้นหลังสั่งเพิ่ม ไม่ใช่จอ Parsec ตัวแรกที่เจอ (โปรแกรมอื่นอาจใช้ไดรเวอร์นี้ด้วย)
- ไม่กำหนดตำแหน่งเอง ให้ Windows ใช้ตำแหน่งที่ผู้ใช้เคยจัดไว้

- [ ] **Step 1: เขียน test ของ `best_mode`**
  - หน้าต่าง `(1280,800)` กับรายการที่มี 1280x800 ได้ตัวนั้น `Landscape`; `(800,1280)` ได้ 1280x800 `Portrait`
  - `(1528,720)` เมื่อมี 1528x720 ได้ตัวนั้น; เมื่อไม่มี เลือกโหมดที่เหลือแถบดำน้อยที่สุด ถ้าเท่ากันเลือกโหมดที่จำนวนพิกเซลใกล้หน้าต่างที่สุด
  - รายการว่างได้ `None`
- [ ] **Step 2:** `cargo test -p castnoah-host displays` ต้องไม่ผ่าน แล้วเขียนให้ผ่าน
- [ ] **Step 3: เขียน test `#[ignore]` กับไดรเวอร์จริง** ใน `tests/virtual_display.rs`
  - `appears_beside_the_primary_and_goes_away`: เพิ่มแล้วมีจอเพิ่ม 1 จอ ไม่ใช่จอหลัก และจอหลักเหมือนเดิม; drop แล้วรายการจอเท่าเดิมทุกค่า
  - `fits_both_directions`: `fit((1280,800))` และ `fit((800,1280))` คืน `true` และ `display().size` ตรงกัน
  - `add_right_after_drop`: ทำ 3 รอบติดกัน ไม่มีจอค้าง
  - `goes_away_when_the_program_is_killed`: เปิด process ลูกที่ถือจอไว้ ฆ่าทิ้ง จอหายใน 3 วินาที
- [ ] **Step 4:** รันด้วย `-- --ignored --test-threads=1` ต้องไม่ผ่าน แล้วเขียนโค้ดให้ผ่าน
- [ ] **Step 5:** Commit `feat: add virtual display control`

### Task 2: ส่งภาพจากจอเสริม

**Files:** Modify `crates/host/src/capture.rs`, `screen.rs`, `session.rs`; Test ใน `screen.rs`, `crates/host/tests/session.rs`

**Interfaces**
- Consumes: `VirtualDisplay`, `Display`
- Produces:

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)] pub enum ScreenMode { #[default] Mirror, Extend } // session.rs
impl Capture { pub fn monitor(monitor: isize, on_frame: impl Fn() + Send + 'static) -> anyhow::Result<Capture>; }
pub struct ExtendedDisplay { /* private */ }                  // impl FrameSource
impl ExtendedDisplay { pub fn new(on_fit: impl Fn(Option<(u32, u32)>) + Send + 'static) -> anyhow::Result<ExtendedDisplay>; }
impl Session {
    pub fn start(adb: Adb, serial: String, apk_dir: PathBuf, mode: ScreenMode) -> Session;
    pub fn unfitted(&self) -> Option<(u32, u32)>;             // ขนาดหน้าต่างที่ยังไม่มีโหมดพอดี
}
```

- `configure(out)`: เรียก `fit(out)` แล้วจับภาพใหม่จากจอนั้นเมื่อขนาดเปลี่ยน ขนาดและแนวเดิมต้องไม่เปลี่ยนโหมดซ้ำ เพราะจอจะกะพริบ
- จอเสมือนสร้างหลังอุปกรณ์เชื่อมต่อแล้วเท่านั้น เชื่อมต่อไม่สำเร็จจึงไม่กระทบการจัดจอ
- ตอนพัก (กดโฮมบนอุปกรณ์) จอเสริมยังอยู่ เพื่อไม่ให้หน้าต่างย้ายไปมา
- จบเซสชันแล้วจอหายก่อนสถานะเป็น `Ended`

- [ ] **Step 1: เขียน test**
  - `the_source_is_opened_only_after_the_device_connects`: อุปกรณ์ปลอมไม่ต่อเข้ามา ตัวสร้างแหล่งภาพต้องไม่ถูกเรียก
  - `the_source_is_gone_before_the_session_ends`: แหล่งภาพปลอมบันทึกตอน drop ก่อน `Ended`
  - `#[ignore] extended_display_follows_rotation`: `configure` เป็น 1280x800, 800x1280, 800x1280, 1280x800 ภาพแรกของแต่ละครั้งเป็น keyframe ภาพถอดรหัสไม่มีแถบดำ และตัวจับเวลาโหมดเปลี่ยนเพียง 2 ครั้งหลังครั้งแรก
  - `#[ignore] extended_display_shows_a_window_on_it`: วางหน้าต่างสีทึบของ test บนจอเสริม ภาพที่ถอดได้มีสีนั้น และจอหลักไม่อยู่ในภาพ
- [ ] **Step 2:** รันแล้วต้องไม่ผ่าน เขียนโค้ด แล้วรันจนผ่าน รวมทั้ง test เดิมทั้งหมด
- [ ] **Step 3:** Commit `feat: stream an extended display`

### Task 3: ตัวเลือกในหน้าต่าง และปรับให้พอดีจอ

**Files:** Create `crates/host/src/settings.rs`, `crates/host/src/fit.rs`; Modify `ui.rs`, `main.rs`

**Interfaces**
- Consumes: `ScreenMode`, `Session::unfitted`, `VddError`
- Produces: `pub struct Settings` กับ `load(path: &Path) -> Settings`, `mode(&self, serial: &str) -> ScreenMode`, `set_mode(&mut self, serial: &str, mode: ScreenMode) -> io::Result<()>`; `pub fn choose_slots(current: &[Option<(u32,u32,u32)>; 5], wanted: (u32,u32)) -> Option<[Option<(u32,u32,u32)>; 5]>`

```
┌───────────────────────────────────────────────────────────┐
│ CPH2127          พร้อม            [แสดงซ้ำ|จอเสริม]  [เริ่ม] │
│ Hyper_Max_Power  กำลังแสดง · 60 fps  จอเสริม        [หยุด] │
└───────────────────────────────────────────────────────────┘
```

- จำแบบที่เลือกแยกตามเครื่องไว้ที่ `%LOCALAPPDATA%\CastNoah\settings.txt`; ไฟล์เสียหรืออ่านไม่ได้ให้ใช้ `Mirror`
- ระหว่างแสดงอยู่เปลี่ยนแบบไม่ได้
- ไม่มีไดรเวอร์: "จอเสริมต้องใช้ไดรเวอร์ Parsec Virtual Display Driver ดูวิธีติดตั้งใน README"
- เมื่อ `unfitted()` เป็น `Some`: แสดง "มีแถบดำ เพราะยังไม่มีขนาดจอที่พอดี" กับปุ่ม **ปรับให้พอดีจอ**
- ปุ่มนั้นหยุดการแสดง เปิด `castnoah.exe --fit-display <กว้าง>x<สูง>` ด้วยสิทธิ์ผู้ดูแล (`runas`) แล้วเริ่มใหม่เอง
- `--fit-display`: รับเฉพาะตัวเลข 640 ถึง 4096 เขียน `width`, `height`, `hz`=60 (DWORD) ใน `HKLM\SOFTWARE\Parsec\vdd\<0 ถึง 4>` แล้วรีสตาร์ตเฉพาะอุปกรณ์ `Root\Parsec\VDA`; ใช้ช่องว่างก่อน ห้ามเขียนทับช่องที่มีค่าอยู่ ช่องเต็มให้บอกผู้ใช้
- กด No: "ไม่ได้ปรับขนาด ใช้ต่อได้ตามปกติแต่จะมีแถบดำ" และไม่ถามซ้ำเอง

- [ ] **Step 1: เขียน test**: `Settings` เก็บแล้วอ่านกลับได้ และทนไฟล์เสีย; `choose_slots` ใช้ช่องว่างแรก คืนของเดิมถ้ามีขนาดนั้นแล้ว และคืน `None` เมื่อเต็ม; ตัวแยก `--fit-display` ปฏิเสธ `0x0`, `99999x10`, `abc`; ข้อความทุกสถานะใหม่
- [ ] **Step 2:** รันแล้วต้องไม่ผ่าน เขียนโค้ด แล้วรันจนผ่าน
- [ ] **Step 3:** ดูภาพหน้าต่างจริงทุกสถานะใหม่ ข้อความยาวต้องไม่ดันปุ่มออกนอกจอ
- [ ] **Step 4:** Commit `feat: choose between mirror and extended display`

### Task 4: ซ่อนแถบปุ่มของ Android

**Files:** Modify `crates/android/src/lib.rs`

- เรียกผ่าน JNI ใน `AndroidApp::run_on_java_main_thread`: `Window.setDecorFitsSystemWindows(false)`, `WindowInsetsController.hide(systemBars())` และ `BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE`
- ทำตอนได้หน้าต่าง และตอนกลับมามี focus; ล้มเหลวให้บันทึกแล้วทำงานต่อ
- ยังเว้นพื้นที่กล้องไว้เหมือนเดิม เพื่อไม่ให้กล้องบังภาพ

- [ ] **Step 1:** เขียนโค้ด แล้ว `cargo xtask dist`
- [ ] **Step 2:** ทั้ง 2 เครื่อง แนวตั้งและแนวนอน: ภาพถ่ายหน้าจอไม่มีแถบปุ่มหรือแถบสถานะ และขนาดใน `Hello`/`Resize` ใหญ่ขึ้นหรือเท่าเดิม (คาดว่าแท็บเล็ตได้ 1280x800 และ 800x1280)
- [ ] **Step 3:** ปัดขอบจอให้แถบโผล่แล้วซ่อนเอง, กดโฮมแล้วกลับมา, ปุ่มย้อนกลับ: ภาพกลับมาเต็มจอ และ `logcat -b crash` ไม่มีแอปเรา
- [ ] **Step 4:** Commit `feat: hide system bars on the device`

### Task 5: วัดผลและเอกสาร

**Files:** Modify `crates/host/src/probe.rs`, `main.rs`, `README.md`

- `--probe <serial> --seconds <n> --extend`: หน้าต่างภาพเคลื่อนไหวไปอยู่บนจอเสริม

- [ ] **Step 1:** เพิ่ม `--extend` พร้อม test ของการแยกอาร์กิวเมนต์
- [ ] **Step 2:** วัดทีละเครื่อง เครื่องละ 30 วินาที ทั้งแบบแสดงซ้ำและจอเสริม ตามเกณฑ์ใน Global Constraints ไม่ผ่านให้หาสาเหตุ ห้ามลดเกณฑ์
- [ ] **Step 3:** กับเครื่องจริง: หมุน 5 ครั้งระหว่างใช้จอเสริม, เริ่มและหยุด 5 ครั้ง, ปิดโปรแกรมจาก Task Manager; หลังแต่ละอย่างรายการจอของ Windows ต้องเหมือนก่อนเริ่ม
- [ ] **Step 4:** README: วิธีติดตั้งไดรเวอร์จากเว็บของ Parsec และตรวจลายเซ็น, วิธีเลือกแบบ, ปรับให้พอดีจอ, วิธีถอนไดรเวอร์, ข้อจำกัด
- [ ] **Step 5:** Commit `feat: measure the extended display`
- [ ] **Step 6:** ให้ผู้ใช้ลองลากหน้าต่างไปวางจริง และใช้งานตามปกติ
