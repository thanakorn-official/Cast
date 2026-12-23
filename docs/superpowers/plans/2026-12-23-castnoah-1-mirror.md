# CastNoah ขั้นที่ 1: แสดงซ้ำจอหลักผ่าน USB: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** กด "เริ่ม" บนคอมแล้วจอหลักไปแสดงบน Android ที่เสียบ USB ทีละเครื่อง โดยลื่นและไม่หน่วงสะสม

**Architecture:** ฝั่งคอมจับภาพด้วย Windows.Graphics.Capture (มีเคอร์เซอร์ติดมาด้วย) ย่อและแปลงสีบน GPU แล้วเข้ารหัส H.264 ด้วย Media Foundation ส่งผ่าน TCP ที่ `adb reverse` ต่อให้ แอป Android ถอดรหัสด้วย MediaCodec ลงจอโดยตรง เมื่อส่งไม่ทันจะทิ้งภาพ **ก่อน** เข้ารหัส จึงไม่ทำให้ภาพที่ส่งไปแล้วเสีย

**Tech Stack:** Rust stable; `windows` 0.101, `eframe` 0.38.1; `android-activity` 0.6.2 (NativeActivity), `ndk` 0.9.0, `jni`; Android SDK build-tools 37.0.0, NDK 28.2.13676358

**Spec:** `docs/superpowers/specs/2026-12-23-castnoah-design.md`

**แผนถัดไป (เขียนเมื่อขั้นนี้วัดผลผ่าน):** 2 จอเสริมและซ่อนแถบนำทาง, 3 การแตะ, 4 ใช้ 2 เครื่องพร้อมกันและต่อใหม่เอง

## Global Constraints

- เขียนด้วย Rust ทั้งสองฝั่ง ไม่มีไฟล์ Java/Kotlin
- ฟังพอร์ตที่ `127.0.0.1` เท่านั้น
- ขั้นนี้ไม่ติดตั้งไดรเวอร์ใดๆ
- Android: `minSdkVersion` 30, `targetSdkVersion` 36, ABI `arm64-v8a`, package `dev.castnoah.app`
- เป้า 60 fps
- ข้อความที่ผู้ใช้เห็นเป็นภาษาไทย
- การทดสอบที่ไม่ขึ้นต่อกันให้รันพร้อมกัน แต่การวัด fps/ความหน่วงต้องรันทีละเครื่องเพื่อไม่ให้ตัวเลขเพี้ยน

## Review Focus

1. จอหยุดนิ่งทันทีหลังมีการเปลี่ยนแปลง: ภาพสุดท้ายต้องไปถึงอุปกรณ์ ไม่ค้างที่ภาพก่อนหน้า (Task 2)
2. หมุนเครื่อง หรือสลับแอปแล้วกลับมา ระหว่างแสดงภาพ: ภาพต้องกลับมาเต็มจอใหม่ ไม่ค้างหรือแอปปิด (Task 5, 6)
3. ดึงสายกลางคัน: หยุดภายใน 3 วินาที พร้อมข้อความ และกดเริ่มใหม่ได้ (Task 6)
4. อุปกรณ์ยังไม่อนุญาต USB debugging หรือปฏิเสธการติดตั้งแอป: บอกว่าต้องทำอะไรบนเครื่อง (Task 3, 7)
5. โปรแกรมอื่นต่อเข้าพอร์ตโดยไม่มีรหัส: ต้องไม่ได้ภาพหน้าจอ และเครื่องจริงยังต่อได้ (Task 6)

## ไฟล์

| ไฟล์ | หน้าที่ |
|---|---|
| `crates/proto/src/lib.rs` | ข้อความที่สองฝั่งคุยกัน |
| `crates/host/src/layout.rs` | คำนวณตำแหน่งภาพกับแถบดำ |
| `crates/host/src/gate.rs` | ตัดสินว่าจะส่งภาพเมื่อไร |
| `crates/host/src/annexb.rs` | จัดการ SPS/PPS |
| `crates/host/src/adb.rs` | สั่งงานอุปกรณ์ผ่าน adb |
| `crates/host/src/capture.rs`, `encoder.rs` | จับภาพและเข้ารหัส |
| `crates/host/src/session.rs`, `stats.rs` | คุมการส่งภาพ 1 เครื่อง และสถิติ |
| `crates/host/src/ui.rs`, `main.rs` | หน้าต่างและคำสั่ง `--probe` |
| `crates/android/src/lib.rs`, `net.rs`, `decoder.rs`, `AndroidManifest.xml` | แอป Android |
| `xtask/src/main.rs` | สร้าง APK และโฟลเดอร์ `dist/` |

---

### Task 1: Workspace และโปรโตคอล

**Files:** Create `Cargo.toml`, `.gitignore` (`/target`, `/dist`), `crates/proto/{Cargo.toml,src/lib.rs}`; tests อยู่ใน `lib.rs`

**Interfaces: Produces** (package `castnoah-proto`)

```rust
pub const VERSION: u16 = 1;
pub const MAX_PAYLOAD: usize = 8 * 1024 * 1024;
pub enum Message {
    Hello { version: u16, token: [u8; 16], width: u32, height: u32 }, // Android -> คอม
    Resize { width: u32, height: u32 },          // Android -> คอม, ใช้เมื่อกลับจาก Pause ด้วย
    Pause,                                       // Android -> คอม
    Ack { seq: u32 },                            // เมื่อส่งภาพเข้าตัวถอดรหัสแล้ว
    Rendered { seq: u32, device_us: u64 },       // เมื่อสั่งแสดงภาพแล้ว
    Start { width: u32, height: u32, fps: u32 }, // คอม -> Android, ก่อนภาพแรกของทุกขนาด
    Frame { seq: u32, keyframe: bool, data: Vec<u8> },
    Ping { host_us: u64 },
    Pong { host_us: u64, device_us: u64 },
}
pub fn write_message(w: &mut impl Write, m: &Message) -> io::Result<()>;
pub fn read_message(r: &mut impl Read) -> io::Result<Message>;
```

รูปแบบ: ชนิด `u8`, ความยาว `u32` little-endian, แล้วตามด้วยเนื้อหา little-endian ตามลำดับฟิลด์

- [ ] **Step 1:** ที่ `CastNoah` รัน `git init` (ตอนนี้โฟลเดอร์นี้ไปอยู่ใต้ repo ที่ `C:\` จึงต้องมี repo ของตัวเอง) แล้วสร้าง workspace
- [ ] **Step 2: เขียน test**
  - `round_trips_every_variant`: เขียนแล้วอ่านทุก variant ได้ค่าเดิม
  - `reads_across_split_packets`: reader ที่คืนทีละ 1 ไบต์ยังอ่านได้ถูก
  - `rejects_oversized_length`: ความยาว `MAX_PAYLOAD + 1` ได้ `ErrorKind::InvalidData` โดยไม่จองหน่วยความจำ
  - `rejects_unknown_type_and_short_payload`: ได้ `InvalidData` ไม่ panic
- [ ] **Step 3:** `cargo test -p castnoah-proto` ต้องไม่ผ่าน
- [ ] **Step 4:** เขียนโค้ดตาม interface
- [ ] **Step 5:** รันซ้ำ ต้องผ่านทั้งหมด
- [ ] **Step 6:** Commit `feat: add wire protocol` (รวมเอกสารใน `docs/`)

### Task 2: ตรรกะการส่งภาพ

**Files:** Create `crates/host/{Cargo.toml,src/lib.rs,src/layout.rs,src/gate.rs,src/annexb.rs}`

**Interfaces: Produces** (package `castnoah-host`)

```rust
pub struct Rect { pub x: u32, pub y: u32, pub w: u32, pub h: u32 }
pub fn letterbox(src: (u32, u32), dst: (u32, u32)) -> Rect; // ทุกค่าเป็นเลขคู่
pub fn encode_size(device: (u32, u32)) -> (u32, u32);       // ปัดลงเป็นเลขคู่

pub struct FrameGate { /* private */ }
impl FrameGate {
    pub const MAX_IN_FLIGHT: usize = 3;
    pub const IDLE_REPEATS: u32 = 3;
    pub fn new(fps: u32) -> Self;
    pub fn offer(&mut self);                    // มีภาพใหม่จากจอ
    pub fn poll(&mut self, now: Instant) -> Option<u32>; // Some(seq) = เข้ารหัสภาพล่าสุดตอนนี้
    pub fn ack(&mut self, seq: u32);
    pub fn next_deadline(&self) -> Option<Instant>;
}
/// เติม header หน้า access unit ถ้าเป็น IDR แต่ไม่มี SPS (NAL type 7)
pub fn ensure_parameter_sets(au: Vec<u8>, header: &[u8]) -> Vec<u8>;
```

ภาพที่เข้ารหัสมีขนาดเท่าจออุปกรณ์และวาดแถบดำมาจากคอม ฝั่ง Android จึงไม่ต้องจัดวางเอง

- [ ] **Step 1: เขียน test**
  - `letterbox((1920,1080),(1600,720)) == Rect{x:160,y:0,w:1280,h:720}`
  - `letterbox((1920,1080),(1280,800)) == Rect{x:0,y:40,w:1280,h:720}`
  - `letterbox((1920,1080),(720,1600))`: `w == 720`, `h == 404`, ทุกค่าเป็นเลขคู่และไม่เกินขอบ
  - `caps_144hz_input_at_60`: offer ที่ 144 Hz นาน 1 วินาที, ack ทันที ได้ 59 ถึง 61 ภาพ
  - `stops_when_acks_stop`: ไม่ ack เลย ส่งได้ 3 ภาพแล้ว `poll` คืน `None`
  - `last_frame_survives_backpressure`: offer ขณะเต็ม แล้ว ack 1 ครั้งโดยไม่ offer อีก `poll` ต้องคืน `Some`
  - `repeats_last_frame_when_idle_then_stops`: หลัง offer ครั้งเดียว ส่งรวม 4 ภาพ (1 + `IDLE_REPEATS`) แล้ว `next_deadline() == None` เพื่อดันภาพที่ค้างในตัวถอดรหัสออกมา
  - `ensure_parameter_sets`: เติมให้ IDR ที่ไม่มี SPS; ไม่แตะ IDR ที่มี SPS และภาพที่ไม่ใช่ IDR; รองรับ start code ทั้ง 3 และ 4 ไบต์
- [ ] **Step 2:** `cargo test -p castnoah-host` ต้องไม่ผ่าน
- [ ] **Step 3:** เขียนโค้ด โดย `poll` เลื่อนเวลาถัดไปทีละช่วงคงที่ (ไม่นับใหม่จาก `now` เว้นแต่ช้าเกิน 1 ช่วง) เพื่อให้ได้ 60 fps จริง
- [ ] **Step 4:** รันซ้ำ ต้องผ่าน
- [ ] **Step 5:** Commit `feat: add frame pacing and layout`

### Task 3: สั่งงานอุปกรณ์ผ่าน adb

**Files:** Create `crates/host/src/adb.rs`

**Interfaces: Produces**

```rust
pub enum DeviceState { Ready, Unauthorized, Offline }
pub struct Device { pub serial: String, pub model: String, pub state: DeviceState }
pub enum AdbError { NotFound, InstallBlocked, Failed(String) } // Display เป็นภาษาไทย
#[derive(Clone)] pub struct Adb { /* path */ }
impl Adb {
    pub fn locate() -> Result<Adb, AdbError>;
    pub fn devices(&self) -> Result<Vec<Device>, AdbError>;
    pub fn installed_version(&self, serial: &str) -> Result<Option<String>, AdbError>;
    pub fn install(&self, serial: &str, apk: &Path) -> Result<(), AdbError>;
    pub fn reverse(&self, serial: &str, port: u16) -> Result<(), AdbError>;
    pub fn remove_reverse(&self, serial: &str, port: u16) -> Result<(), AdbError>;
    pub fn launch(&self, serial: &str, port: u16, token: &[u8; 16]) -> Result<(), AdbError>;
    pub fn stop_app(&self, serial: &str) -> Result<(), AdbError>;
}
pub fn parse_devices(out: &str) -> Vec<Device>;
pub fn parse_version_name(dumpsys: &str) -> Option<String>;
```

- `locate` ค้นตามลำดับ: ตัวแปร `CASTNOAH_ADB`, ข้างไฟล์โปรแกรม, `PATH`, `%LOCALAPPDATA%\Android\Sdk\platform-tools`
- เปิด adb ด้วย `CREATE_NO_WINDOW` และหมดเวลาที่ 10 วินาที (`install` 60 วินาที)
- `launch`: `am start -S -n dev.castnoah.app/android.app.NativeActivity --ei port <port> --es token <hex 32 ตัว>`

- [ ] **Step 1: เขียน test**
  - `parse_devices` กับผลจริงของ 2 เครื่องนี้ ได้ `1a2b3c4d`/`CPH2127` และ `TABLET01`/`Hyper_Max_Power` เป็น `Ready`
  - บรรทัด `unauthorized` และ `offline` ได้สถานะตรงกัน; ข้าม `List of devices attached` และบรรทัด `* daemon`
  - `parse_version_name` อ่าน `versionName=0.1.0+abc` ได้ และไม่มีแพ็กเกจได้ `None`
  - `INSTALL_FAILED_USER_RESTRICTED` กลายเป็น `InstallBlocked` ซึ่งข้อความมีคำว่า "กดอนุญาตบนหน้าจออุปกรณ์"
- [ ] **Step 2:** `cargo test -p castnoah-host adb` ต้องไม่ผ่าน
- [ ] **Step 3:** เขียนโค้ด
- [ ] **Step 4:** รันซ้ำ ต้องผ่าน; รัน test `#[ignore] lists_real_devices` ด้วย `-- --ignored` ต้องเห็นทั้ง 2 เครื่อง
- [ ] **Step 5:** Commit `feat: add adb control`

### Task 4: จับภาพและเข้ารหัส

**Files:** Create `crates/host/src/capture.rs`, `crates/host/src/encoder.rs`, `crates/host/tests/capture_encode.rs`

**Interfaces**
- Consumes: `letterbox`, `ensure_parameter_sets`
- Produces:

```rust
pub struct Capture { /* private */ }
impl Capture {
    pub fn primary(on_frame: impl Fn() + Send + 'static) -> anyhow::Result<Capture>;
    pub fn device(&self) -> &ID3D11Device;
    pub fn size(&self) -> (u32, u32);
    pub fn latest(&self) -> Option<ID3D11Texture2D>; // BGRA ภาพล่าสุด เก็บไว้ใช้ซ้ำได้
}
pub struct EncodedFrame { pub keyframe: bool, pub data: Vec<u8> } // Annex B
pub struct Encoder { /* private */ }
impl Encoder {
    pub fn new(device: &ID3D11Device, src: (u32, u32), out: (u32, u32), fps: u32, bitrate: u32) -> anyhow::Result<Encoder>;
    pub fn encode(&mut self, tex: &ID3D11Texture2D, force_key: bool) -> anyhow::Result<Vec<EncodedFrame>>;
    pub fn name(&self) -> &str;
}
```

- สร้าง D3D11 device บน adapter ที่จอหลักต่ออยู่ (เครื่องนี้คือ AMD) และเปิด multithread protection
- `ID3D11VideoProcessor` ย่อภาพ วางตาม `letterbox` พื้นหลังดำ และแปลง BGRA เป็น NV12
- เลือก H.264 MFT แบบฮาร์ดแวร์ของ adapter เดียวกันก่อน ถ้าสร้างไม่ได้ให้ใช้ `H264 Encoder MFT` ของ Windows
- ค่า: Baseline profile, CBR, `CODECAPI_AVLowLatencyMode` = true, ไม่มี B-frame, GOP 10 วินาที, 8 Mbps
- ถ้าปิดกรอบสีเหลืองรอบจอด้วย `SetIsBorderRequired(false)` ไม่ได้ ให้ทำงานต่อ

- [ ] **Step 1: เขียน test** `#[ignore] encodes_primary_display`: เข้ารหัส 60 ภาพที่ 1600x720; ภาพแรกเป็น keyframe และมี NAL 7, 8, 5; ได้ภาพออกไม่ต่ำกว่า 58; `force_key` ที่ภาพ 30 ทำให้ได้ keyframe ใหม่ไม่เกินภาพ 32; พิมพ์ชื่อตัวเข้ารหัสและเวลาเฉลี่ยต่อภาพ
- [ ] **Step 2:** `cargo test -p castnoah-host --test capture_encode -- --ignored --nocapture` ต้องไม่ผ่าน
- [ ] **Step 3:** เขียน `capture.rs` แล้ว `encoder.rs`
- [ ] **Step 4:** รันซ้ำ ต้องผ่าน และเวลาเฉลี่ยต่ำกว่า 16 ms ต่อภาพ ถ้าใช้ตัวซอฟต์แวร์แทนให้รายงานไว้
- [ ] **Step 5:** Commit `feat: capture and encode primary display`

### Task 5: แอป Android และการสร้าง APK

**Files:** Create `crates/android/{Cargo.toml,AndroidManifest.xml,src/lib.rs,src/net.rs,src/decoder.rs}`, `xtask/{Cargo.toml,src/main.rs}`, `.cargo/config.toml` (alias `xtask`), `crates/host/examples/hello.rs`

**Interfaces**
- Consumes: `castnoah-proto`, `Adb`
- Produces: `cargo xtask apk` สร้าง `dist/castnoah.apk` และ `dist/castnoah.version` (`0.1.0+<12 ตัวแรกของ sha256 ของ .so>` ค่าเดียวกับ `versionName`); `cargo xtask dist` เพิ่ม `dist/castnoah.exe`

พฤติกรรมแอป:
- อ่าน `port` และ `token` จาก intent ผ่าน JNI ถ้าไม่มีให้ปิดตัวเอง
- เมื่อมีหน้าต่าง: ต่อ `127.0.0.1:port` แล้วส่ง `Hello` พร้อมขนาดหน้าต่างจริง
- ได้ `Start`: สร้างตัวถอดรหัส `video/avc` ใหม่ ตั้ง `low-latency` = 1 และแสดงลงหน้าต่างโดยตรง
- ส่ง `Ack` หลังใส่ข้อมูลเข้าตัวถอดรหัส ส่ง `Rendered` หลังสั่งแสดง (แยกกันเพราะตัวถอดรหัสบางรุ่นเก็บภาพไว้ก่อน ถ้ารอแสดงแล้วค่อย ack อาจค้างทั้งระบบ)
- มีภาพถอดเสร็จหลายภาพพร้อมกัน ให้แสดงเฉพาะภาพล่าสุด
- หน้าต่างหาย: ปล่อยตัวถอดรหัสก่อนคืนหน้าต่าง แล้วส่ง `Pause`; หน้าต่างกลับมาหรือเปลี่ยนขนาด: ส่ง `Resize`
- การเชื่อมต่อขาด: ปิดแอป
- Manifest: `INTERNET`, `screenOrientation="fullUser"`, `configChanges="orientation|screenSize|screenLayout|smallestScreenSize|keyboardHidden"`, `Theme.NoTitleBar.Fullscreen`, `extractNativeLibs="true"`; เปิดจอค้างด้วย `KEEP_SCREEN_ON`

`xtask apk`: `cargo build --release --target aarch64-linux-android` ด้วย linker `aarch64-linux-android30-clang.cmd` แล้ว `aapt2 link`, ใส่ `lib/arm64-v8a/libcastnoah.so`, `zipalign -P 16 4`, `apksigner` ใช้ Java จาก `C:\Program Files\Android\Android Studio\jbr` (Java 8 ใน PATH เก่าเกินไป) และเก็บกุญแจ debug ไว้ที่ `.keys/debug.keystore` ซึ่งอยู่ใน `.gitignore`

- [ ] **Step 1:** เขียน `examples/hello.rs`: รับ serial, ติดตั้งและเปิดแอป, พิมพ์ทุกข้อความที่ได้ แล้วส่งภาพจาก Task 4 นาน 10 วินาที
- [ ] **Step 2:** เขียน `xtask` และแอป แล้วรัน `cargo xtask apk`; `apksigner verify` ต้องผ่าน
- [ ] **Step 3:** รัน `hello` ทีละเครื่อง ต้องได้ `Hello` ที่มี token ตรงกัน และได้ `Rendered`
- [ ] **Step 4:** ถ่ายภาพหน้าจอด้วย `adb exec-out screencap -p` ทั้ง 2 เครื่อง แล้วเปิดดู: เห็นจอคอมสัดส่วนถูกต้อง
- [ ] **Step 5:** หมุนเครื่อง และกดปุ่มโฮมแล้วกลับมา ต้องได้ `Pause`/`Resize` ตามลำดับ และ `adb logcat -b crash -d` ไม่มี `dev.castnoah.app`
- [ ] **Step 6:** Commit `feat: add Android receiver`

### Task 6: คุมการส่งภาพและวัดผล

**Files:** Create `crates/host/src/session.rs`, `crates/host/src/stats.rs`, `crates/host/src/main.rs`, `crates/host/tests/session.rs`

**Interfaces**
- Consumes: ทุกอย่างจาก Task 1 ถึง 5
- Produces:

```rust
pub trait FrameSource: Send {                       // test ใช้ตัวปลอม
    fn configure(&mut self, out: (u32, u32)) -> anyhow::Result<()>; // ภาพถัดไปเป็น keyframe
    fn has_new_frame(&mut self) -> bool;
    fn encode(&mut self) -> anyhow::Result<Vec<EncodedFrame>>;
}
pub enum SessionState { Connecting, Streaming, Paused, Ended(Option<String>) } // String = ข้อความไทย
pub struct StatsSnapshot { pub fps: f32, pub latency_ms_p50: f32, pub latency_ms_p95: f32 }
pub struct Session { /* private */ }
impl Session {
    pub fn start(adb: Adb, serial: String, apk_dir: PathBuf) -> Session;
    pub fn state(&self) -> SessionState;
    pub fn stats(&self) -> StatsSnapshot;
    pub fn stop(&mut self);                         // รอจน thread จบ; Drop เรียกให้
}
pub fn accept_device(l: &TcpListener, token: &[u8; 16], timeout: Duration) -> anyhow::Result<(TcpStream, (u32, u32))>;
pub fn run_stream(s: TcpStream, size: (u32, u32), src: Box<dyn FrameSource>, stop: Arc<AtomicBool>, shared: Arc<Shared>) -> anyhow::Result<()>;
```

- Listener ผูก `127.0.0.1:0` และใช้พอร์ตเดียวกันใน `adb reverse`; token สุ่มใหม่ทุกครั้ง; `TCP_NODELAY`
- `Ping` ทุก 1 วินาที; ไม่ได้รับอะไรเลย 3 วินาทีถือว่าขาด; เขียนข้อมูลหมดเวลาที่ 3 วินาที
- ความหน่วง = เวลา `Rendered` (แปลงเป็นเวลาคอมด้วย `Ping`/`Pong` ที่ RTT ต่ำสุด) ลบเวลาที่จับภาพ
- ติดตั้งแอปเมื่อ `installed_version` ไม่ตรงกับ `castnoah.version`
- จบแล้วล้าง `adb reverse` และปิดแอปบนอุปกรณ์

- [ ] **Step 1: เขียน test** ด้วย TCP จริงบน localhost และอุปกรณ์ปลอม
  - `wrong_token_gets_nothing_and_real_device_still_connects`: ตัวแรกส่ง token ผิด ต้องถูกปิดโดยได้ 0 ไบต์ ตัวที่สองต่อได้
  - `silent_client_does_not_block_accept`: ตัวที่ต่อแล้วเงียบถูกตัดที่ 2 วินาที
  - `resize_sends_start_then_keyframe`: หลัง `Resize` ข้อความภาพถัดไปต้องเป็น `Start` ขนาดใหม่ตามด้วย `Frame { keyframe: true }`
  - `pause_stops_frames_until_resize`
  - `slow_device_never_has_more_than_three_unacked`
  - `disconnect_ends_within_three_seconds`
- [ ] **Step 2:** `cargo test -p castnoah-host --test session` ต้องไม่ผ่าน
- [ ] **Step 3:** เขียนโค้ด พร้อมคำสั่ง `castnoah --probe <serial> --seconds <n>` ที่เปิดหน้าต่างภาพเคลื่อนไหว 60 fps แล้วพิมพ์ fps, p50, p95 และ p50 ของ 10 วินาทีแรกเทียบกับ 10 วินาทีสุดท้าย
- [ ] **Step 4:** รันซ้ำ ต้องผ่าน
- [ ] **Step 5:** `cargo xtask dist` แล้วรัน `--probe` เครื่องละ 30 วินาที ทีละเครื่อง เกณฑ์ (ผมตั้งเอง): เฉลี่ยไม่ต่ำกว่า 55 fps, p95 ไม่เกิน 80 ms, p50 ช่วงท้ายสูงกว่าช่วงแรกไม่เกิน 10 ms ถ้าไม่ผ่านให้ใช้ superpowers:systematic-debugging ห้ามลดเกณฑ์เอง
- [ ] **Step 6:** ขอให้ผู้ใช้ดึงสายระหว่างแสดงภาพ: ต้องจบภายใน 3 วินาที เสียบแล้วเริ่มใหม่ได้
- [ ] **Step 7:** Commit `feat: stream primary display over USB`

### Task 7: หน้าต่างโปรแกรม

**Files:** Create `crates/host/src/ui.rs`, `README.md`; Modify `crates/host/src/main.rs`

**Interfaces**
- Consumes: `Adb::devices`, `Session`
- Produces: `pub fn run() -> eframe::Result`; `pub fn status_text(d: &Device, s: Option<&SessionState>) -> String`

```
CastNoah
┌──────────────────────────────────────────────┐
│ CPH2127            กำลังแสดง · 60 fps · 42 ms   [หยุด] │
│ Hyper_Max_Power    พร้อม                      [เริ่ม] │
└──────────────────────────────────────────────┘
```

- อ่านรายชื่ออุปกรณ์ทุก 2 วินาทีใน thread แยก หน้าต่างต้องไม่ค้าง
- ขั้นนี้แสดงได้ทีละเครื่อง ระหว่างแสดงอยู่ปุ่ม "เริ่ม" ของเครื่องอื่นกดไม่ได้
- ใช้ฟอนต์ `C:\Windows\Fonts\LeelawUI.ttf` ถ้าไม่มีใช้ `tahoma.ttf` (ฟอนต์ในตัวของ egui ไม่มีภาษาไทย)
- ปิดหน้าต่างแล้วหยุดการแสดงภาพให้เรียบร้อย

- [ ] **Step 1: เขียน test** `status_text`: `Unauthorized` ได้ "กดอนุญาต USB debugging บนหน้าจออุปกรณ์"; `Offline` ได้ "อุปกรณ์ไม่ตอบสนอง ลองถอดสายแล้วเสียบใหม่"; `Ready` ได้ "พร้อม"; `Ended(Some(m))` ได้ `m`
- [ ] **Step 2:** `cargo test -p castnoah-host ui` ต้องไม่ผ่าน
- [ ] **Step 3:** เขียนโค้ด; ไม่มีอุปกรณ์แสดง "เสียบสาย USB และเปิด USB debugging บนอุปกรณ์"; หา adb ไม่เจอแสดงข้อความของ `AdbError::NotFound`
- [ ] **Step 4:** รันซ้ำ ต้องผ่าน; `cargo clippy --workspace --exclude castnoah-android -- -D warnings` ต้องสะอาด
- [ ] **Step 5:** เปิด `dist/castnoah.exe` แล้วถ่ายภาพหน้าต่าง: สระและวรรณยุกต์ไทยอ่านออก กดเริ่มและหยุดได้กับทั้ง 2 เครื่อง
- [ ] **Step 6:** เขียน `README.md` วิธีสร้างและใช้งาน แล้ว Commit `feat: add control window`
