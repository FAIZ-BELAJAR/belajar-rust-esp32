#![no_std]
#![no_main]

use esp_backtrace as _;
use esp_hal::{self as eh, delay, gpio::Flex, rtc_cntl::sleep::TimerWakeupSource, system::{CpuControl, Stack}, time::Duration};
use eh::{
    clock::CpuClock,
    delay::Delay,
    gpio::{Level, Output, OutputConfig},
    i2c::master::I2c, // Tambahan driver I2C esp-hal
    main,
};



use core::{fmt::Write, ptr::addr_of_mut, sync::atomic::{AtomicU8, AtomicU32, Ordering}};
esp_bootloader_esp_idf::esp_app_desc!();



extern crate alloc;
use alloc::boxed::Box;

// Import untuk OLED (embedded-graphics & ssd1306)
use embedded_graphics::{
    mono_font::{ascii::FONT_6X10, MonoTextStyleBuilder},
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use ssd1306::{I2CDisplayInterface, Ssd1306, mode::DisplayConfig, size::DisplaySize128x64};

// Import untuk Interrupt (tambahan)
// Butuh di Cargo.toml: critical-section = "1"
use core::{cell::RefCell, sync::atomic::AtomicBool};
use critical_section::Mutex;
use esp_hal::{
    gpio::{Event, Input, InputConfig, Io, Pull},
    handler,
    time::Instant,
};

mod dht11_gue;

static mut APP_CORE_STACK: Stack<8192> = Stack::new();

static HITUNG_CORE1: AtomicU32 = AtomicU32::new(0);

// Data yang dibagi antara ISR dan main (bagian Management Interrupt)
// Atomic dipakai untuk angka/flag sederhana, tanpa lock
static TOMBOL_DITEKAN: AtomicBool = AtomicBool::new(false);
static JUMLAH_TEKAN: AtomicU32 = AtomicU32::new(0);
static TERAKHIR_MS: AtomicU32 = AtomicU32::new(0); // untuk debounce

static TOMBOL_DITEKAN2: AtomicBool = AtomicBool::new(false);
static JUMLAH_TEKAN2: AtomicU32 = AtomicU32::new(0);
static TERAKHIR_MS2: AtomicU32 = AtomicU32::new(0);

// Objek hardware yang dipakai ISR dibungkus Mutex<RefCell<Option<..>>>
// Option karena static butuh nilai awal sebelum Input-nya ada (None dulu, diisi di main)
static TOMBOL: Mutex<RefCell<Option<Input<'static>>>> = Mutex::new(RefCell::new(None));
static TOMBOL2: Mutex<RefCell<Option<Input<'static>>>> = Mutex::new(RefCell::new(None));

// ISR (Interrupt Service Routine): jalan otomatis tiap ada sinyal turun di GPIO27
// Aturan: singkat, tanpa flush OLED, tanpa alokasi heap, tanpa delay, dan WAJIB clear interrupt
#[handler]
fn gpio_isr() {
    critical_section::with(|cs| {
        let mut slot = TOMBOL.borrow_ref_mut(cs);
        if let Some(tombol) = slot.as_mut() {
            if tombol.is_interrupt_set() {
                // debounce sederhana: abaikan kalau < 50 ms dari tekanan sebelumnya
                let sekarang = Instant::now().duration_since_epoch().as_millis() as u32;
                if sekarang.wrapping_sub(TERAKHIR_MS.load(Ordering::Relaxed)) > 100 {
                    TERAKHIR_MS.store(sekarang, Ordering::Relaxed);
                    JUMLAH_TEKAN.fetch_add(1, Ordering::Relaxed);
                    TOMBOL_DITEKAN.store(true, Ordering::Release);
                }
                tombol.clear_interrupt(); // WAJIB, kalau lupa ISR dipanggil terus dan chip terlihat hang
            }
        }

         let mut slot2 = TOMBOL2.borrow_ref_mut(cs);
        if let Some(tombol2) = slot2.as_mut() {
            if tombol2.is_interrupt_set() {
                let sekarang = Instant::now().duration_since_epoch().as_millis() as u32;
                if sekarang.wrapping_sub(TERAKHIR_MS2.load(Ordering::Relaxed)) > 100 {
                    TERAKHIR_MS2.store(sekarang, Ordering::Relaxed);
                    JUMLAH_TEKAN2.fetch_add(1, Ordering::Relaxed);
                    TOMBOL_DITEKAN2.store(true, Ordering::Relaxed);
                }
                tombol2.clear_interrupt(); // WAJIB juga untuk tombol kedua
            }
        }
    });
}

#[main]
fn main() -> ! {
    
    // Initial
    // di esp-hal, diawal kode program kita, kita diwajibkan untuk melakukan inisialisasi pada konfigurasi esp kita, seperti cpu clock, peripheral, dan semacam nya
    // Kita bisa melakukan config dengan menggunakan fungsi Config::default()
    // dari fungsi tersebut, kita bisa mengatur juga clock cpu dari esp
    // dengan method .with_cpu_clock(CpuClock::opsi(bisa _80Mhz/160Mhz/240Mhz))
    // setelahnya fungsi Config::default() akan mengembalikan Struct Config dimana belum otomatis menjalankan konfigurasinya
    // Untuk menjalankan Konfigurasinya kita perlu menjalankan fungsi init(Config) dan akan mengembalikan peripherals
    let mut config: esp_hal::Config = esp_hal::Config::default();

    // ======================================================================================================================================== 

    // Clock Management 
    // Di esp-hal kita bisa mengatur konfigurasi clock (mhz) dari esp 32 sesuai yang kita mau 
    // Clock diatur di dalam struct Config
    // Kita bisa menggunakan method with_cpu_clock dari struct Config untuk mengatur Clock nya 
    // Kita bisa menggunakan enums CpuClock dimana di dalam enum CpuClock akan ada 3 nilai opsi yang diberikan 
    // _80MHz -> untuk menyeting bahwa clock cpu akan berada di angka 80MHz
    // _160MHz -> untuk menyeting bahwa clock cpu akan berada di angka 160MHz
    //_240MHz -> untuk menyeting bahwa clock cpu akan berada di angka 240MHz
    // Kita hanya boleh melakukan perubahan maksimal sejauh sampai sebelum melakukan looping
    // Kita tidak diperbolehkan mengubah clock saat sudah masuk program loop
    // Alasan:
    // Banyak hal dihitung dari clock saat dibuat. Baud rate UART, kecepatan I2C, dan pembagi timer dihitung dari frekuensi clock saat driver dibuat. Kalau clock berubah di bawahnya, semua itu melenceng diam-diam.
    // Dua core jalan bersamaan. Mengganti clock CPU berarti dua core ikut berubah di tengah instruksi, dan PLL butuh waktu untuk stabil.
    // Clocks disimpan sekali. Library menyimpan konfigurasi aktif sebagai nilai tetap di init, jadi kode lain bisa mengandalkannya tanpa takut berubah

    config = config.with_cpu_clock(CpuClock::_80MHz);

    // ================================================================================================================================================================================================

    // Peripherals
    // Di esp32 Peripherals bertidak sebagai
    // Katalog Fisik Cip: Mewakili seluruh inventaris dan modul perangkat keras nyata yang ada di dalam chip ESP32 (seperti pin GPIO, UART, I2C, Timer, dan ADC).
    // Token Kepemilikan Mutlak: Bertindak sebagai "kunci akses eksklusif" yang memastikan setiap modul hardware hanya dipegang dan dikontrol oleh satu bagian program saja.
    // Pencegah Konflik (Safety): Menerapkan aturan kepemilikan (ownership) ala Rust untuk mencegah bug berbahaya seperti race condition atau konfigurasi hardware ganda.
    let peripherals: eh::peripherals::Peripherals = esp_hal::init(config);


    // Setup Layar OLED
    // tidak menjadi topik inti kita, karna kita akan fokus memahami dulu ekosistem mikrokontroller esp32 dahulu

    let i2c_prot = I2c::new(
        peripherals.I2C0,
        eh::i2c::master::Config::default(),
    ).unwrap().with_sda(peripherals.GPIO22).with_scl(peripherals.GPIO23);

    let ui = I2CDisplayInterface::new(i2c_prot);
    let mut layar = Ssd1306::new(ui, DisplaySize128x64, ssd1306::rotation::DisplayRotation::Rotate0).into_buffered_graphics_mode();

    layar.init().unwrap();

    let text_style = MonoTextStyleBuilder::new().font(&FONT_6X10).text_color(BinaryColor::On).build();

    // ===============================================================================================================================================

    // Peripherals.GPIO
    // kita pasti tahu bahwa mikrokontroller memiliki pin pin yang tersebar di dalam nya
    // dan nantinya kita akan mengontrol komponen komponen robotic atau elektronika dengan menggunakan pin pin tersebut
    // nah di esp-hal, hal ini sudah disediakan di crate esphal, dengan menggunakan function Output::new(peripherals.GPION(Dimana N adalah pin yang ingin kita manipulasi), Level::Low(default), OutputConfig::default())
    // Bebas dipakai (aman buat input/output biasa)
    // GPIO4 → D4
    // GPIO5 → D5
    // GPIO13 → D13
    // GPIO14 → D14
    // GPIO16 → D16 (RX2)
    // GPIO17 → D17 (TX2)
    // GPIO18 → D18 (VSPI SCK)
    // GPIO19 → D19 (VSPI MISO)
    // GPIO21 → D21 (SDA)
    // GPIO22 → D22 (SCL)
    // GPIO23 → D23 (VSPI MOSI)
    // GPIO25 → D25 (DAC1)
    // GPIO26 → D26 (DAC2)
    // GPIO27 → D27
    // GPIO32 → D32
    // GPIO33 → D33

    // Strapping pin (bisa dipakai, tapi hati-hati pas boot)

    // GPIO0 → D0 (BOOT; harus HIGH pas boot normal, LOW = mode flash)
    // GPIO2 → D2 (LED onboard; harus LOW/floating pas mode flash)
    // GPIO12 → D12 (MTDI; HIGH pas boot bisa bikin gagal boot di flash 3.3V)
    // GPIO15 → D15 (MTDO; ngeluarin log boot, pull-up internal)

    // Input only (gak bisa output, gak ada pull-up/down internal)

    // GPIO34 → 34 (ADC1)
    // GPIO35 → 35 (ADC1)
    // GPIO36 → VP (ADC1)
    // GPIO39 → VN (ADC1)

    // Serial USB (jangan dipakai kalau masih butuh Serial Monitor/upload)

    // GPIO1 → TX (UART0 TX)
    // GPIO3 → RX (UART0 RX)

    // Jangan dipakai (nyambung ke flash SPI internal)

    // GPIO6 → CLK flash
    // GPIO7 → D0 flash
    // GPIO8 → D1 flash
    // GPIO9 → D2 flash
    // GPIO10 → D3 flash
    // GPIO11 → CMD flash

    // Status Pin:
    // Jenis status pin di esp hal terbagi menjadi 3, yakni
    // Input : pin khusus baca (menerima tegangan)
    // Output: pin khusus tulis, push-pull (mengubah ubah tegangan)
    // Flex: gabungan dari keduanya baca&tulis (membaca dan mengubah ubah tegangan)
    // Pada dasarnya pin itu berstatus hanya Low(tak ada tegangan) High (ada tegangan)
    
    // Output
    // Output adalah struct di esp_hal untuk menjadikan pin GPIO sebagai pengeluar tegangan (mengubah-ubah tegangan)
    // Jenis outputnya push-pull: pin aktif mendorong ke HIGH (3.3V) dan menarik ke LOW (0V)
    // Output memiliki 3 parameter pada fungsi new:
    // 1. pin           -> pin yang dituju, contoh peripherals.GPIO4
    //                     tipenya impl OutputPin, jadi hanya pin yang mampu jadi output yang diterima compiler
    //                     (pin input-only seperti GPIO34-39 ditolak saat compile, bukan gagal diam-diam saat runtime)
    // 2. initial_level -> level pin saat pertama kali jadi output: Level::Low (0V) atau Level::High (3.3V)
    //                     penting supaya pin tidak sempat "berkedip" ke level yang tidak diinginkan saat dibuat
    // 3. config        -> OutputConfig: mengatur drive mode (push-pull atau open-drain),
    //                     kekuatan drive (seberapa kuat pin mendorong arus), dan arah pull
    //                     OutputConfig::default() cukup untuk LED dan transistor
    //
    //     impl<'d> Output<'d>
    //         pub fn new(
    //             pin: impl OutputPin + 'd,
    //             initial_level: Level,
    //             config: OutputConfig,
    //         ) -> Self
    //
    // Method yang sering dipakai
    // set_high() / set_low()   -> beri 3.3V / 0V
    // set_level(Level)         -> sama, tapi levelnya dioper sebagai nilai
    // toggle()                 -> balik level (HIGH jadi LOW, LOW jadi HIGH)
    // is_set_high() / is_set_low() / output_level()   -> membaca kembali nilai yang TERAKHIR DITULIS, bukan mengukur tegangan fisik di pin
    // apply_config(&config)    -> mengganti konfigurasi belakangan, misalnya ke open-drain
    //
    // Catatan
    // 1. Arus pin ESP32 kecil, cukup untuk LED (pakai resistor) atau menggerakkan transistor/MOSFET
    //    Jangan langsung ke motor atau relay, pakai transistor/MOSFET/modul relay
    // 2. Pin dipegang satu Output pada satu waktu (ownership), pin yang sama tidak bisa jadi Output dan Input sekaligus
    // 3. Output<'d> juga mengimplementasikan trait OutputPin dari embedded-hal, jadi driver pihak ketiga bisa memakainya

    // Input
    // Input adalah struct di esp_hal untuk menjadikan pin GPIO sebagai pembaca tegangan
    // Input membaca tegangan pin lalu mengubahnya jadi nilai logika Level (High atau Low)
    // Input memiliki 2 parameter pada fungsi new (tidak ada initial_level karena pin ini tidak mengeluarkan tegangan):
    // 1. pin    -> pin yang dituju, tipenya impl InputPin
    // 2. config -> InputConfig: terutama arah pull (Pull::Up, Pull::Down, atau Pull::None)
    //
    //     impl<'d> Input<'d>
    //         pub fn new(
    //             pin: impl InputPin + 'd,
    //             config: InputConfig,
    //         ) -> Self
    //
    // Pull (resistor internal)
    // Pull::Up   : pin ditarik ke HIGH saat tidak ada sinyal, cocok untuk tombol ke GND (ditekan = LOW)
    // Pull::Down : pin ditarik ke LOW saat tidak ada sinyal, cocok untuk tombol ke 3.3V (ditekan = HIGH)
    // Pull::None : tanpa pull, pin bisa mengambang (floating) dan membaca nilai acak kalau tidak ada yang menggerakkannya
    // Pin input-only (GPIO34-39) tidak punya pull internal, pakai resistor eksternal kalau butuh
    //
    // Method yang sering dipakai
    // is_high() / is_low() / level()  -> membaca level pin sekarang (polling)
    // apply_config(&config)           -> mengganti konfigurasi belakangan
    //
    // Method interrupt (butuh feature unstable di Cargo.toml)
    // listen(Event::...)    -> aktifkan interrupt untuk pin ini, handler diset lewat Io::set_interrupt_handler
    // unlisten()            -> matikan interrupt untuk pin ini
    // is_interrupt_set()    -> apakah pin ini yang memicu interrupt (dipakai di ISR)
    // clear_interrupt()     -> bersihkan penanda interrupt (WAJIB di ISR)
    // wait_for_*().await    -> menunggu event dengan async (untuk Embassy, bukan super-loop)
    //
    // Catatan
    // 1. Semua pin GPIO berbagi SATU handler interrupt, jadi di handler cek is_interrupt_set() per pin
    // 2. Event level (LowLevel/HighLevel) terus memicu selama level bertahan, handler wajib unlisten atau program terjebak loop
    // 3. Memanggil listen lagi pada pin yang sama menimpa listen sebelumnya

    // Flex
    // Flex adalah pin fleksibel: bisa jadi input, output, atau keduanya sekaligus
    // Berstatus unstable, butuh feature unstable di esp-hal
    // Flex memiliki 1 parameter pada fungsi new:
    // 1. pin -> pin yang dituju, tipenya impl Pin
    // Flex::new TIDAK mengubah mode apa pun: pin belum jadi input maupun output sampai kita menyalakannya sendiri
    //
    //     impl<'d> Flex<'d>
    //         pub fn new(pin: impl Pin + 'd) -> Self
    //
    // Input stage dan output stage punya status enable yang terpisah
    // set_output_enable(true/false)   -> nyalakan/matikan driver output
    // set_input_enable(true/false)    -> nyalakan/matikan buffer input
    // Menyalakan satu sisi tidak mengubah sisi lain, dan mematikan sisi tidak melupakan konfigurasinya
    // Mematikan output tidak mengubah level yang terakhir di-set, hanya melepas driver-nya
    //
    // Konfigurasi
    // apply_input_config(&InputConfig)    -> atur input, TAPI tidak menyalakan input buffer
    // apply_output_config(&OutputConfig)  -> atur output, TAPI tidak menyalakan driver output
    // Arah pull dipakai bersama oleh input dan output (satu pull untuk dua sisi)
    //
    // Cara pakai yang benar untuk output
    // 1. set_high()/set_low()/set_level() lebih dulu untuk menentukan level awal
    // 2. baru set_output_enable(true), supaya level awalnya sudah benar saat driver aktif
    //
    // Method lain: is_high(), is_low(), level(), is_set_high(), is_set_low(), listen(), is_interrupt_set()
    //
    // Kapan dipakai
    // Protokol satu kabel yang arahnya berganti di tengah komunikasi (contoh DHT11):
    // ESP menarik pin ke LOW sebagai sinyal mulai (output), lalu melepasnya dan membaca balasan sensor di kabel yang sama (input)
    // Pada kode ini: Flex::new(peripherals.GPIO25) di core 1 untuk pin sensor
    // Kalau arah pin tidak pernah berubah, pakai Output atau Input saja, lebih sederhana dan lebih sulit salah

    let mut pins: [Output; 5] = [
        Output::new(peripherals.GPIO4, Level::Low, OutputConfig::default()), 
        Output::new(peripherals.GPIO5, Level::Low, OutputConfig::default()), 
        Output::new(peripherals.GPIO13, Level::Low, OutputConfig::default()), 
        Output::new(peripherals.GPIO14, Level::Low, OutputConfig::default()), 
        Output::new(peripherals.GPIO16, Level::Low, OutputConfig::default())];

    // ====================================================================================================

    // Management Memory
    // Berbeda dengan development program di komputer dimana memory dan rom tersedia sangat banyak
    // di embedded system, memory dan rom hanya tersedia sangat sedikit
    // Maka dari itu, developer harus pintar pintar melakukan management memory
    // ada beberapa Masalah memory yang sering muncul di development embedded sys
    // 1. OOM(Out Of Memory): disebabkan oleh memory leak, yang tak pernah dibersihkan selama program berjalan
    // 2. Dangling Pointer: mereferensikan data pada alamat memory yang sudah tidak ada
    // 3. Stack Overflow: Terlalu banyak fungsi bersarang (rekursi) atau alokasi variabel lokal 
    //    yang kelewat besar, bikin memori stack nabrak batasan RAM yang sempit.
    // 4. Memory Fragmentation: Alokasi dan de-alokasi memori dinamis (heap) yang terus-menerus 
    //    bikin sisa RAM terpecah-pecah jadi blok kecil, akibatnya alokasi besar berikutnya gagal 
    //    padahal total RAM masih cukup (biasanya dihindari dengan pakai static allocation).
    // 5. Buffer Overflow: Menulis data melebihi kapasitas ukuran buffer yang disediakan, 
    //    bisa menimpa data di alamat memori sebelahnya dan bikin program nge-hang atau 
    //    bahkan celah keamanan.
    
    // heap_allocator!
    // Macro dari crate esp_alloc yang menyiapkan heap supaya Box, Vec, dan String bisa dipakai di no_std
    // Tanpa heap yang terdaftar, setiap alokasi dinamis akan gagal karena belum ada memori yang bisa dibagikan
    //
    // Yang dikerjakan macro ini, berurutan:
    // 1. Membuat array statis sebesar `size` byte (static mut HEAP: MaybeUninit<[u8; size]>), belum diisi apa pun
    //    Karena ukuran array harus diketahui saat compile, `size` HARUS konstanta (angka atau ekspresi konstan), bukan variabel
    // 2. Atribut yang kita tulis di depannya (contoh #[esp_hal::ram(reclaimed)]) menentukan array itu ditaruh di region RAM yang mana
    // 3. Mendaftarkan array itu sebagai satu region ke allocator global esp_alloc::HEAP, dengan label memori internal
    //    esp_alloc::HEAP adalah #[global_allocator], yaitu yang dipanggil Rust tiap ada Box::new, Vec::push, String::from
    //
    // Karena macro ini mengembang jadi blok kode (bukan deklarasi), ia dipanggil DI DALAM fungsi
    // Taruh di main, sesudah esp_hal::init dan sebelum alokasi pertama
    //
    // Bentuk penulisan
    // heap_allocator!(size: N);
    //   heap di RAM biasa, region yang sama dengan stack, jadi ikut mengurangi jatah stack
    // heap_allocator!(#[esp_hal::ram(reclaimed)] size: N);
    //   heap di RAM sisa bootloader yang sudah tidak terpakai, tidak mengurangi jatah stack (yang dipakai di sini)
    // Boleh dipanggil lebih dari sekali: tiap panggilan menambah satu region ke heap yang sama
    //   contoh: reclaimed 64 KB + biasa 36 KB (pola template resmi saat WiFi dipakai)
    // Macro ini hanya untuk RAM internal chip, PSRAM eksternal didaftarkan lewat macro lain (psram_allocator!)
    //
    // Kalau heap penuh: alokasi gagal dan program panic (pesannya terlihat lewat esp_backtrace)
    // Ukuran heap TETAP sejak compile, tidak tumbuh sendiri dan tidak bisa dinaikkan saat program berjalan
    esp_alloc::heap_allocator!(#[esp_hal::ram(reclaimed)] size: 98768);

    // PENTING: hitung dulu sebelum menentukan ukuran heap, jangan asal angka
    // Ukuran heap yang salah punya tiga akibat berbeda:
    // 1. Terlalu kecil              -> alokasi gagal dan panic saat runtime, kadang baru muncul setelah lama jalan
    // 2. Terlalu besar di RAM biasa -> memakan jatah stack, hasilnya stack overflow yang diam-diam (linker TIDAK memeriksa stack)
    // 3. Terlalu besar di reclaimed -> linker menolak (region overflowed), region ini punya batas maksimum tetap
    //    angka 98768 berasal dari template esp-generate untuk ESP32, jangan dinaikkan
    //
    // Langkah menghitung
    // 1. Daftar semua data dinamis di program (Vec, Box, String dari alloc)
    //    ukuran tiap item = jumlah elemen (capacity) x size_of::<tipe>()
    //    contoh: Vec<f32> kapasitas 28 = 28 x 4 = 112 byte, Box<[u8; 4096]> = 4096 byte
    // 2. Jumlahkan semuanya, lalu tambah ruang untuk overhead allocator dan fragmentasi
    //    pakai margin 20-30% di atas kondisi TERBURUK (worst case), bukan rata-rata
    // 3. Ukur kebutuhan nyata saat program berjalan di kondisi terberat
    //    esp_alloc::HEAP.used() dan esp_alloc::HEAP.free() mengembalikan pemakaian sekarang dan sisanya
    //    sesuaikan ukuran heap dengan hasil ukur, bukan dengan tebakan
    // 4. Kalau heap ditaruh di RAM biasa (tanpa reclaimed), hitung juga sisa untuk stack
    //    sisa stack core 0 = RAM data chip - (.data + .bss, lihat lewat cargo size) - heap
    //    Stack<N> core 1 juga ikut masuk .bss, jadi ikut mengurangi sisa itu
    //    sisa stack core 0 sebaiknya masih >= 24 KB
    // 5. Setiap kali ukuran heap diubah atau ada fitur baru yang memakai heap, hitung dan ukur ulang
    //
    // Pada kode ini
    // Belum ada Box/Vec/String dari alloc yang dipakai (teks OLED memakai heapless::String di stack,
    // framebuffer ssd1306 ±1 KB juga di stack), jadi kebutuhan heap nyatanya mendekati 0
    // 98768 di region reclaimed tidak mengurangi stack jadi aman, tapi itu angka template, bukan hasil hitungan
    // Kalau nanti proyek memakai heap, jangan salin angka ini begitu saja, hitung ulang

    // ===========================================================================================================================

        // Delay
    // Delay adalah struct di esp_hal::delay untuk menunggu selama waktu tertentu (blocking)
    // Bentuknya struct kosong tanpa state, tidak memegang pin atau peripheral
    // Jadi Delay::new() murah, bisa di-copy, bisa dibuat di setiap core, dan methodnya memakai &self (tidak perlu mut)
    //
    // Cara kerja: busy-wait
    // delay() mencatat waktu mulai dengan Instant::now(), lalu berputar dalam loop sampai waktu yang diminta habis
    // Artinya CPU TIDAK tidur: core yang memanggilnya aktif penuh dan tidak mengerjakan hal lain selama menunggu
    // Interrupt tetap jalan selama delay, karena loop-nya tidak mematikan interrupt
    //
    // Method
    // delay(Duration)      -> dasar dari semua method, contoh delay.delay(Duration::from_millis(800))
    // delay_millis(u32)    -> milidetik
    // delay_micros(u32)    -> mikrodetik
    // delay_nanos(u32)     -> nanodetik, tapi dibulatkan ke atas ke mikrodetik, resolusi nyata 1 us
    //
    // Sifat
    // 1. "Setidaknya" selama waktu yang diminta, bukan tepat. Bisa telat kalau ada interrupt yang sedang jalan
    // 2. Resolusi mikrodetik, jangan andalkan untuk timing di bawah beberapa mikrodetik
    // 3. Berbasis Instant (waktu dinding), tidak bergantung clock CPU di esp-hal 1.x
    //    versi lama (0.16) berbeda: butuh Delay::new(&clocks) dan menghitung dari frekuensi CPU
    // 4. Hanya core yang memanggil yang berhenti, core lain tetap jalan
    // 5. Mengimplementasikan trait DelayNs dari embedded-hal, bisa dioper ke crate driver (untuk itu deklarasi let mut delay)
    //
    // Jangan dipakai di
    // 1. Dalam ISR (mencuri waktu main)
    // 2. Dalam critical_section::with (interrupt tertahan)
    // 3. Loop utama yang harus responsif (gunakan Instant dan jadwal non-blocking)
    // 4. Proyek baterai (CPU tetap aktif penuh, gunakan sleep_light atau sleep_deep)
    let delay = esp_hal::delay::Delay::new();

    // =============================================================================================================
  
    // Management Core CPU
    // Berbeda dengan di komputer dengan OS dimana cpu, thread dll, sudah diatur oleh OS, lagi lagi di embedded kita betul betul di bebaskan untuk melakukan management nya manual sendiri
    // Kita bisa menggunakan struct CpuControl untuk melakukan kontrol pada CPU
    // Dengan cara menggunakan function dari esp_hal::CpuControl::new(peripherals.CPU_CTRL)
    
    let mut cpu_control = CpuControl::new(peripherals.CPU_CTRL);
    // Konsep dasar
    // ESP32 punya 2 core: Core 0 (PRO_CPU) dan Core 1 (APP_CPU)
    // Core 0 otomatis nyala dan menjalankan fungsi main kita
    // Core 1 mati sampai kita nyalain manual dengan CpuControl::start_app_core(stack, closure)
    // Kalau WiFi/BLE tidak dipakai, kedua core bebas kita pakai sepenuhnya
    // Cpu::current() bisa dipakai untuk mengecek kode sedang jalan di core mana

    // Stack milik core 1
    // Core 1 tidak bisa berbagi stack dengan core 0, jadi kita wajib menyediakan stack sendiri
    // Caranya dengan membuat static Stack<N>, contoh: static mut APP_CORE_STACK: Stack<8192> = Stack::new();
    // Stack ini masuk ke .bss (RAM statis), jadi ikut mengurangi sisa RAM yang tersedia
    // Mulai dari 8 KB, naikkan ke 16 KB kalau closure memakai log, format string, atau array besar
    // Stack overflow di core 1 sama diam-diamnya dengan core 0, jadi crash tanpa pesan jelas

    // Closure dan ownership
    // Program untuk core 1 dikirim lewat closure yang diberi keyword move
    // Pin atau peripheral yang dipakai di dalam closure dipindahkan (moved) ke core 1
    // Artinya pin itu tidak bisa lagi dipakai di core 0, ownership Rust mencegah dua core rebutan hardware yang sama
    // Closure harus berisi loop {} karena core 1 tidak punya OS yang menutup programnya

      // Berbagi data antar core
    // Memori (RAM dan heap) dilihat oleh kedua core, tapi akses bersamaan harus aman
    // 1. AtomicXxx (AtomicU32, AtomicBool, dll): untuk angka atau flag sederhana, tanpa lock
    //    Ordering::Relaxed cukup kalau hanya butuh nilainya, bukan urutan antar variabel
    // 2. critical_section::Mutex<RefCell<T>>: untuk struct atau data yang lebih kompleks
    // 3. Queue/channel (misal heapless::spsc::Queue): untuk kirim data satu arah antar core
    // Jangan pakai static mut untuk data yang dibagi, itu sumber data race

    // Catatan penting
    // 1. delay_millis itu blocking, core yang memanggilnya berhenti total selama waktu itu
    //    Dengan 2 core, tiap core bisa punya timing sendiri tanpa saling menunggu
    // 2. Heap (esp_alloc) aman dipakai dua core, tapi alokasi berulang di dua core bikin saling antre
    // 3. Peripheral dipakai satu core saja, kalau butuh dipakai bersama, bungkus dengan Mutex
    // 4. Di debug build, panic di core 1 tidak otomatis menghentikan core 0
    // 5. Kalau butuh banyak task dengan penjadwalan otomatis (preemptive, mirip FreeRTOS),
    //    pakai esp-rtos atau Embassy, itu level di atas CpuControl yang bare-metal

    // Guard (jangan sampai ke-drop)
    // start_app_core mengembalikan sebuah guard
    // Kalau guard ini di-drop (misalnya ditulis let _ = ...), core 1 langsung dimatikan
    // Makanya harus ditampung ke variabel bernama, contoh: let _guard = ...

    // Ini akan berjalan di core 1

    let mut su1 = Output::new(peripherals.GPIO25, Level::High, OutputConfig::default());
    su1.set_high();
    let _guard = cpu_control
    .start_app_core(unsafe {&mut *addr_of_mut!(APP_CORE_STACK)}, move || {
        let delay = Delay::new();

        delay.delay(Duration::from_millis(5000));

        loop {
            delay.delay(Duration::from_millis(2000));
            if HITUNG_CORE1.load(Ordering::Relaxed) == 4 {
                HITUNG_CORE1.store(0, Ordering::Relaxed);
            } else {
                HITUNG_CORE1.fetch_add(1, Ordering::Relaxed);
            }
            
        }
    } ).unwrap();

    // ====================================================================================================================

    // Management Interrupt

    // 1. Apa itu interrupt
    // Selama ini program kita memakai polling: loop terus berputar dan mengecek "ada kejadian belum?"
    // Interrupt membalik cara itu: hardware yang "menyela" CPU saat kejadian terjadi (tombol ditekan, timer habis, data UART masuk)
    // Analogi: polling = membuka pintu tiap beberapa detik untuk melihat ada tamu atau tidak, interrupt = memasang bel pintu
    // CPU berhenti sebentar dari kerjaan sekarang, lompat ke fungsi khusus, lalu kembali persis ke tempat semula
    // Fungsi khusus itu disebut ISR (Interrupt Service Routine), esp-hal menyebutnya handler, artinya sama
    // Kita tidak perlu menulis kode "kembali ke tempat semula", hardware dan esp-hal yang mengurus
    // Keuntungannya respons cepat tanpa mengecek terus, dan main tetap bebas mengerjakan hal lain
    // Contoh: main sedang sibuk flush OLED, tombol yang ditekan tetap tertangkap karena yang menangkapnya hardware

    // 2. Urutan kejadian saat interrupt terjadi
    // 1) Sinyal di pin berubah (tombol ditekan), hardware GPIO menandai "pin ini memicu" pada sebuah status bit
    // 2) Penanda itu diteruskan ke interrupt controller chip, yang meminta perhatian CPU
    // 3) CPU menyelesaikan instruksi yang sedang berjalan, menyimpan posisi dan keadaannya, lalu lompat ke handler
    // 4) Handler berjalan sampai selesai
    // 5) CPU memulihkan keadaan dan melanjutkan main PERSIS dari titik tadi, main tidak tahu pernah disela
    // Status bit di langkah 1 tetap menyala sampai kita membersihkannya sendiri (clear_interrupt), makanya clear itu wajib

    // 3. Interrupt itu BERBAGI WAKTU, bukan PARALEL (konsep terpenting di bab ini)
    // Satu core hanya menjalankan satu urutan instruksi pada satu waktu
    // Jadi di core yang sama, main dan ISR TIDAK berjalan bersamaan, mereka bergantian memakai CPU yang sama:
    //   - saat ISR jalan, main DIBEKUKAN di tempatnya (tidak maju satu instruksi pun)
    //   - saat ISR selesai, main lanjut dari titik beku itu
    //   - main tidak bisa menyela ISR, yang bisa menyela ISR hanya hardware (interrupt lain yang berprioritas lebih tinggi)
    // Dari luar terlihat "seperti paralel" karena pergantiannya sangat cepat, tapi sebenarnya mereka antre di satu CPU
    // Akibat langsung: waktu ISR adalah waktu yang DICURI dari main
    //   ISR 50 mikrodetik = main telat 50 mikrodetik
    //   ISR 20 milidetik  = OLED, loop, dan semua kerjaan main di core itu telat 20 milidetik
    //
    // Siapa yang bergantian dan siapa yang benar-benar paralel:
    //   main (core 0) vs ISR (core 0)      -> BERGANTIAN. ISR menyela main kapan saja, di baris mana pun
    //   ISR vs ISR (di core yang sama)     -> BERURUTAN. satu selesai dulu, kecuali yang berprioritas lebih tinggi menyela
    //   core 0 vs core 1                   -> PARALEL SUNGGUHAN. dua CPU jalan di saat yang sama
    //   ISR (core 0) vs closure (core 1)   -> PARALEL SUNGGUHAN, karena beda core
    // Satu-satunya paralel sungguhan di ESP32 adalah antar dua core
    // Menambah banyak ISR TIDAK menambah kecepatan, hanya menambah jumlah hal yang berebut waktu CPU yang sama

    // 4. Dua jenis bahaya saat berbagi data, penangkalnya berbeda tapi alat yang dipakai sama
    // a) Disela (di core yang sama): ISR memotong main di tengah operasi "baca, ubah, tulis"
    //    contoh: main membaca counter = 5, ISR menyela lalu mengubahnya jadi 7, main melanjutkan dan menulis 6, perubahan ISR hilang
    // b) Paralel (beda core): dua core mengakses data yang sama di saat yang sama
    // AtomicXxx dan critical_section aman untuk keduanya, maka pakai itu untuk semua data yang dibagi
    // Variabel biasa (non-atomic) yang dibagi ISR dan main atau dua core = data race

    // 5. Interrupt tidak antre dan tidak dihitung
    // Penanda interrupt hanya satu bit "ada kejadian atau tidak", BUKAN penghitung
    // Kalau pin memicu lagi sebelum ISR sempat jalan (ISR sebelumnya lambat, atau interrupt tertahan di critical section),
    // kejadian bisa menyatu jadi satu, jadi JUMLAH_TEKAN bisa lebih kecil dari jumlah tekanan sebenarnya
    // Interrupt yang datang saat tertahan umumnya tidak hilang, ia tertunda (pending) dan jalan setelah penahannya selesai
    // Detail persisnya bergantung hardware, cek manual chip. Pegangannya: ISR dan critical_section harus super singkat

    // 6. Semua pin GPIO BERBAGI satu sumber interrupt dan satu handler
    // GPIO27, GPIO26, dan pin GPIO lainnya tidak punya ISR sendiri-sendiri, semuanya memanggil SATU fungsi yang sama (gpio_isr)
    // Karena itu gpio_isr harus menanyakan "pin mana yang memicu?" lewat is_interrupt_set() pada tiap pin,
    // dan membersihkan (clear_interrupt) tiap pin yang memicu
    // Dua tombol ditekan hampir bersamaan: satu panggilan gpio_isr bisa mendapati KEDUANYA menyala, jadi tiap blok harus dicek
    // Pin yang sudah listen tapi tidak pernah di-clear (misal blok TOMBOL2 lupa ditulis di gpio_isr)
    // membuat ISR dipanggil terus tanpa henti, main beku, program terlihat hang
    // Mendaftarkan handler GPIO kedua kali MENGGANTI handler lama, bukan menambah
    // Peripheral yang berbeda (timer, UART) punya sumber dan handler masing-masing, jadi ISR bisa banyak selama sumbernya berbeda

    // 7. Alur interrupt di esp-hal
    // 1. Siapkan static pembawa data dan wadah objek hardware (TOMBOL, TOMBOL2, atomic) sebelum handler ditulis
    // 2. Tulis fungsi handler dengan atribut #[handler] (lihat gpio_isr di atas main)
    // 3. Daftarkan ke sistem: Io::new(peripherals.IO_MUX) lalu io.set_interrupt_handler(gpio_isr)
    // 4. Buat hardware-nya (Input) lalu aktifkan sumbernya: tombol.listen(Event::FallingEdge)
    // 5. Di dalam handler, WAJIB bersihkan penanda interrupt: tombol.clear_interrupt()
    // Tanpa langkah 5 interrupt dianggap masih aktif, handler dipanggil berulang dan chip terlihat hang
    // Aturan urutan: semua yang dibutuhkan ISR (handler terdaftar, objek hardware sudah ada di static)
    // harus siap SEBELUM interrupt diaktifkan (listen). Itu sebabnya listen dan replace ditaruh dalam satu critical section
    // Di versi esp-hal ini atribut #[handler] dan method listen berstatus unstable, butuh feature unstable di Cargo.toml

    // 8. Jenis event GPIO (kapan interrupt dipicu)
    //     pub enum Event {
    //         RisingEdge,
    //         FallingEdge,
    //         AnyEdge,
    //         LowLevel,
    //         HighLevel,
    //     }
    // Varian        Artinya           Kapan memicu
    // RisingEdge    Tepi naik         Sekali, saat sinyal berubah LOW -> HIGH
    // FallingEdge   Tepi turun        Sekali, saat sinyal berubah HIGH -> LOW (cocok untuk tombol dengan pull-up, ditekan = LOW)
    // AnyEdge       Tepi mana saja    Sekali tiap perubahan, naik maupun turun, dibedakan dengan membaca tombol.is_low() di handler
    // LowLevel      Level rendah      Terus-menerus selama sinyal berada di LOW
    // HighLevel     Level tinggi      Terus-menerus selama sinyal berada di HIGH
    //
    // Edge vs level
    // Sinyal:  HIGH ─────┐         ┌───── HIGH
    //                    │         │
    //          LOW       └─────────┘
    //                    ↑         ↑
    //               FallingEdge  RisingEdge
    //                    └─ LowLevel aktif di sepanjang bagian bawah ini ─┘
    // Edge (tepi) memicu sekali per perubahan, aman dan yang hampir selalu dipakai
    // Level memicu TERUS selama kondisinya bertahan. Kalau handler tidak berhenti listen, ISR dipanggil lagi begitu selesai,
    // main tidak sempat jalan, program terlihat hang. Level hanya untuk kasus khusus (pin INT sensor yang tetap aktif sampai dibaca)
    // Satu pin memakai satu event pada satu waktu, memanggil listen lagi menimpa pilihan sebelumnya

    // 9. Aturan emas ISR (semua turunan dari "ISR mencuri waktu main", lihat poin 3)
    // 1. SINGKAT. Set flag atau tambah counter lalu keluar
    //    selama ISR jalan, main di core itu beku dan interrupt lain berprioritas sama atau lebih rendah menunggu
    // 2. Jangan flush OLED (ratusan mikrodetik sampai puluhan milidetik lewat I2C), jangan info!/println, jangan delay
    // 3. Jangan alokasi heap (Vec::push, Box::new, String), allocator bisa sedang dipakai main yang disela, bisa deadlock atau lambat
    // 4. Wajib clear interrupt
    // 5. Kerjaan berat dilempar ke main lewat flag: ISR cuma bilang "ada kejadian", main yang mengerjakan
    // Pola ini disebut "deferred work": ISR menandai, main yang mengeksekusi

    // 10. Berbagi data ISR dan main
    // 1. AtomicBool / AtomicU32: untuk flag dan counter sederhana (TOMBOL_DITEKAN, JUMLAH_TEKAN)
    //    fetch_add menambah counter dalam satu operasi tak terpotong, tidak bisa disela di tengah
    //    swap(false) membaca sekaligus mereset flag dalam satu operasi, jadi tidak ada celah ISR menyelip lalu flag hilang
    // 2. critical_section::with: menahan interrupt di core ini selama blok berjalan
    //    kalau core lain juga mencoba masuk critical section, ia menunggu sampai blok ini selesai
    //    core lain TIDAK berhenti total, hanya tertahan kalau ia ikut mencoba masuk critical section
    //    Dipakai untuk objek yang diakses ISR dan main, seperti Input pada static TOMBOL
    // 3. Mutex<RefCell<Option<T>>>: pola standar objek hardware yang dipakai ISR
    //    Mutex untuk akses aman (butuh bukti cs dari critical_section), RefCell untuk mengubah isi, Option karena awalnya kosong (None)
    // 4. Queue (heapless::spsc::Queue): kalau yang dikirim ISR adalah data, bukan sekadar sinyal
    // Pasangan Ordering Release (penulis) dan Acquire (pembaca) menjamin data yang ditulis sebelum flag terlihat setelah flag dibaca
    // Ordering::Relaxed cukup untuk counter murni yang tidak berkaitan dengan data lain
    // Blok di dalam critical_section::with harus super pendek, selama blok berjalan interrupt di core itu tertahan (lihat poin 5)

    // 11. Interrupt dan core
    // ISR jalan di core yang mendaftarkannya (core yang memanggil set_interrupt_handler dan listen)
    // Pada kode ini pendaftaran dilakukan di main, jadi ISR jalan di core 0
    // Kalau ingin ISR di core 1, lakukan pendaftaran dari dalam closure core 1
    // Aturan ini perlu dibuktikan sendiri: simpan Cpu::current() ke atomic di dalam ISR, lalu tampilkan di main
    // Satu sumber interrupt dipakai satu handler, jadi jangan daftarkan hal yang sama dari dua core
    // Efeknya ke pembagian kerja: ISR di core 0 hanya menyela main di core 0, closure core 1 tidak terganggu
    // Tapi ISR (core 0) dan closure (core 1) yang berbagi data itu PARALEL sungguhan, jadi atomic tetap wajib

    // 12. Prioritas interrupt
    // Tiap interrupt punya level prioritas. Interrupt berprioritas lebih tinggi bisa menyela ISR berprioritas lebih rendah
    // Interrupt dengan prioritas sama atau lebih rendah menunggu ISR yang sedang jalan selesai
    // Di esp-hal prioritas ditentukan lewat atribut handler:
    //   #[handler(priority = esp_hal::interrupt::Priority::Priority2)]
    // Kalau tidak ditulis, prioritasnya Priority::min() (yang terendah)
    // Artinya secara default semua handler sama-sama berprioritas rendah, jadi saling menunggu, bukan saling menyela
    // Pegangan: kerjaan yang timing-nya kritis berprioritas lebih tinggi, tapi tetap harus super singkat

    // 13. Debounce
    // Tombol mekanis "bergetar" beberapa milidetik saat ditekan, satu tekanan bisa memicu banyak interrupt
    // Solusi sederhana (dipakai di gpio_isr): catat waktu tekanan terakhir, abaikan kalau selisihnya < 50 ms
    // Tiap tombol butuh penanda waktunya sendiri (TERAKHIR_MS, TERAKHIR_MS2), jangan dipakai bersama
    // Wrapping: gunakan wrapping_sub agar tetap benar saat counter waktu u32 overflow

    // 14. Bug umum
    // 1. Lupa clear_interrupt (termasuk untuk TOMBOL2): handler dipanggil terus, program seperti hang
    // 2. ISR terlalu berat (flush OLED, log): main tertahan, interrupt lain terlewat
    // 3. Variabel biasa (non-atomic) dibagi ISR dan main: data race, nilai bisa rusak atau tidak terlihat
    // 4. Lupa debounce: satu tekanan terhitung banyak kali
    // 5. Memakai pin tombol yang sama dengan fungsi lain (GPIO27 dan GPIO26 di sini bebas, sedangkan strapping pin berisiko)
    // 6. Menyimpan objek yang dipakai ISR di static mut: gunakan Mutex<RefCell<Option<T>>>
    // 7. Dua tombol memakai satu static: replace() kedua menimpa dan membuang tombol pertama. Satu objek hardware = satu static
    // 8. Menganggap ISR dan main jalan paralel: ISR yang lama membuat main beku, bukan berjalan berdampingan
    // 9. Menganggap interrupt dihitung: kejadian yang datang saat masih pending bisa menyatu jadi satu
    // 10. critical_section terlalu panjang: interrupt tertahan lama, tekanan tombol bisa terlewat

    // 15. Penjelasan gpio_isr (fungsi di atas main)
    // critical_section::with(|cs| { ... })
    //   ISR sendiri masuk critical section supaya akses ke TOMBOL dan TOMBOL2 aman dari core lain dan dari main
    // slot = TOMBOL.borrow_ref_mut(cs)           -> meminjam isi static TOMBOL
    // slot.as_mut()                              -> Option<&mut Input>, None kalau belum diisi main
    // tombol.is_interrupt_set()                  -> apakah pin INI yang memicu? (gpio_isr dipanggil untuk semua pin GPIO)
    // debounce dengan Instant dan wrapping_sub   -> abaikan getaran tombol < 50 ms
    // JUMLAH_TEKAN.fetch_add / TOMBOL_DITEKAN.store -> hasilnya dititipkan lewat atomic untuk dibaca main
    // tombol.clear_interrupt()                   -> WAJIB, untuk tiap pin yang memicu
    // Blok yang sama diulang untuk TOMBOL2 (static, counter, dan penanda waktu sendiri)

    // 16. Penjelasan kode setup di main
    // Wiring contoh: tombol antara GPIO27 dan GND, pull-up internal aktif (Pull::Up), jadi ditekan = LOW
    // Daftarkan handler lebih dulu, baru aktifkan listen, supaya tidak ada interrupt yang tiba saat handler belum siap

    // Io::new(peripherals.IO_MUX)
    // Mengambil token IO_MUX (blok hardware pengelola pin) dan membungkusnya jadi struct Io
    // Io adalah tempat mendaftarkan handler interrupt GPIO, karena semua pin GPIO berbagi satu sumber interrupt
    // mut dibutuhkan karena set_interrupt_handler mengubah isi Io
    let mut io = Io::new(peripherals.IO_MUX);

    // io.set_interrupt_handler(gpio_isr)
    // Mendaftarkan gpio_isr sebagai fungsi yang dipanggil otomatis tiap ada interrupt GPIO (dari pin MANA PUN yang listen)
    // Ini baru pendaftaran, interrupt belum aktif sampai listen() dipanggil di bawah
    // Memanggil ini dua kali akan MENGGANTI handler lama, jadi cukup sekali untuk semua pin GPIO
    // Pendaftaran dilakukan di main (core 0), jadi ISR akan jalan di core 0
    io.set_interrupt_handler(gpio_isr);

    // Input::new(peripherals.GPIO27, ...)
    // Mengubah GPIO27 menjadi pin input (pin khusus baca tegangan)
    // peripherals.GPIO27 dipindahkan (moved) ke variabel tombol, jadi pin ini tidak bisa dipakai lagi di tempat lain
    // mut dibutuhkan karena listen() dan clear_interrupt() mengubah state pin
    let mut tombol = Input::new(
        peripherals.GPIO27,
        // InputConfig::default().with_pull(Pull::Up)
        // Mengaktifkan resistor pull-up internal: saat tombol dilepas pin ditarik ke HIGH (3.3V)
        // Saat tombol ditekan, pin tersambung ke GND jadi LOW
        // Tanpa ini pin mengambang (floating) dan membaca nilai acak, jadi tombol tidak butuh resistor eksternal
        InputConfig::default().with_pull(Pull::Down),
    );

    // Tombol kedua di GPIO26, konfigurasi sama. Objek hardware-nya terpisah dan nanti punya static sendiri (TOMBOL2)
    // Keduanya tetap dilayani oleh SATU handler yang sama (gpio_isr), lihat poin 6
    let mut tombol2 = Input::new(peripherals.GPIO26, InputConfig::default().with_pull(Pull::Down));

    // critical_section::with(|cs| { ... })
    // Menjalankan blok di dalamnya dengan interrupt di core ini ditahan sementara (core lain menunggu kalau ikut masuk critical section)
    // cs adalah bukti bahwa kita sedang di dalam critical section, dan dibutuhkan untuk mengakses Mutex (TOMBOL)
    // Dipakai supaya listen dan replace terjadi sebagai satu kesatuan, ISR tidak bisa menyela di antaranya
    critical_section::with(|cs| {
        // tombol.listen(Event::FallingEdge)
        // Mengaktifkan interrupt untuk pin ini, mulai saat ini sinyal turun (HIGH -> LOW) memicu gpio_isr
        // RisingEdge = tepat saat tombol ditekan (karena pull-up), hanya sekali per tekanan
        // Sengaja dipanggil di dalam critical section agar ISR baru bisa jalan setelah tombol sudah ada di static
        tombol.listen(Event::FallingEdge);

        // TOMBOL.borrow_ref_mut(cs).replace(tombol)
        // borrow_ref_mut(cs): meminjam isi static TOMBOL (RefCell) secara mutable, butuh bukti cs
        // replace(tombol): mengisi Option yang tadinya None dengan Some(tombol)
        // Ownership Input dipindah ke static agar bisa diakses ISR (untuk clear_interrupt)
        // Setelah baris ini variabel tombol di main sudah tidak bisa dipakai lagi
        TOMBOL.borrow_ref_mut(cs).replace(tombol);
    });

    // tegangan_32: GPIO32 dijadikan output dan di-set HIGH (3.3V tetap)
    // Arus pin ESP32 kecil, hanya untuk beban ringan, jangan untuk motor atau relay
    let mut tegangan_32 = Output::new(peripherals.GPIO32, Level::Low, OutputConfig::default());

    tegangan_32.set_high();

    // Blok kedua untuk tombol2, wadahnya static TOMBOL2 (BUKAN TOMBOL)
    // Kalau memakai TOMBOL lagi, replace() menimpa tombol pertama dan membuangnya (lihat bug umum nomor 7)
    // Idealnya digabung ke blok critical_section pertama, supaya kedua tombol baru "hidup" setelah keduanya ada di static
    critical_section::with(|cs|{
        tombol2.listen(Event::FallingEdge);
        TOMBOL2.borrow_ref_mut(cs).replace(tombol2)
    });

    // Sleep
    // Sleep adalah mode hemat daya: chip mematikan sebagian bagiannya (CPU, RAM, peripheral) sampai ada alasan untuk bangun
    // Beda dari Delay: Delay menunggu sambil CPU tetap aktif penuh, sleep benar-benar menghentikan CPU
    // Dikontrol lewat struct Rtc di esp_hal::rtc_cntl, dibuat dari peripherals.LPWR
    // Berstatus unstable, butuh feature unstable di esp-hal
    //
    // Mode
    // light sleep -> CPU berhenti, RAM dan variabel tetap, program lanjut dari baris setelah sleep_light()
    // deep sleep  -> CPU, sebagian besar RAM, dan peripheral digital mati, setelah bangun chip reset dan main mulai dari awal
    //
    // Method
    // rtc.sleep_light(&[&sumber, ...]) -> tidur ringan, kembali setelah bangun
    // rtc.sleep_deep(&[&sumber, ...])  -> tidur dalam, tidak pernah kembali (tipenya !)
    //
    // Sumber bangun (wake source)
    // TimerWakeupSource::new(Duration)           -> bangun setelah waktu habis (core::time::Duration), jamnya RC kasar
    // Ext0WakeupSource::new(pin, level)          -> bangun dari satu pin RTC
    // Ext1WakeupSource::new(&mut [pin, ...], level) -> bangun dari beberapa pin RTC, satu level untuk semua
    // GpioWakeupSource, Uart0WakeupSource, Uart1WakeupSource -> khusus light sleep
    // Beberapa sumber boleh digabung, chip bangun begitu salah satunya terpenuhi
    //
    // Sifat
    // 1. Deep sleep = reset: variabel, heap, interrupt, dan konfigurasi peripheral hilang, semua diinisialisasi ulang di main
    // 2. Yang bertahan hanya RTC memory (#[esp_hal::ram(unstable(rtc_fast, persistent))]) dan timer RTC
    // 3. Interrupt GPIO biasa tidak bisa membangunkan deep sleep, pakai Ext0/Ext1 (pinnya harus pin RTC, contoh GPIO27 dan GPIO26)
    // 4. wakeup_cause() memberi tahu sumber yang membangunkan, hanya bermakna setelah deep sleep
    // 5. Wajib ada minimal satu sumber bangun, kalau tidak chip bisa tidur selamanya
    //
    // Sebelum tidur
    // 1. delay_millis(100) supaya log serial tidak terpotong
    // 2. matikan beban yang menarik arus (OLED, pin output)
    // 3. pastikan pin pembangun tidak sedang aktif (tombol yang masih ditekan bikin chip langsung bangun lagi)
    //
    // Catatan versi: esp-hal 1.2 ke atas memakai struct LowPower tanpa daftar sumber bangun, cek docs versi yang dipakai
    let mut rtc = esp_hal::rtc_cntl::Rtc::new(peripherals.LPWR);

  
    
    // Ini akan berjalan di core 0 (default)
   // Ini akan berjalan di core 0 (default)
    loop {
        let now_count = HITUNG_CORE1.load(Ordering::Relaxed) as usize;
        if !pins[now_count].is_set_high() {
            pins[now_count].set_high();
        }

        // Buat string untuk ditampilkan ke layar OLED
        let mut buff_pin: heapless::String<17> = heapless::String::new();
        let _ = write!(buff_pin, "Pin: {}", now_count + 1);

        // Hitung tekanan tombol dari ISR (tanda * muncul di frame setelah tombol baru ditekan)
        let baru_ditekan = TOMBOL_DITEKAN.swap(false, Ordering::Acquire);
        let baru_ditekan2: bool = TOMBOL_DITEKAN2.swap(false, Ordering::Acquire);
        let mut buff_tekan: heapless::String<24> = heapless::String::new();
        let _ = write!(
            buff_tekan,
            "Tekan: {}{}",
            JUMLAH_TEKAN.load(Ordering::Relaxed),
            if baru_ditekan { " *" } else { "" }
        );

        let mut buff_tekan2: heapless::String<24> = heapless::String::new();
        let _ = write!(buff_tekan2, 
            "Tekan2: {} {}", JUMLAH_TEKAN2.load(Ordering::Relaxed), 
            if baru_ditekan2 { " *" } else { "" });
    

        layar.clear_buffer();

        // Render teks ke layar dengan koordinat Y berbeda agar tidak bertumpuk
        Text::new(&buff_pin, Point::new(0, 12), text_style).draw(&mut layar).unwrap();
        Text::new(&buff_tekan, Point::new(0, 24), text_style).draw(&mut layar).unwrap();
        Text::new(&buff_tekan2, Point::new(0, 36), text_style).draw(&mut layar).unwrap();

        layar.flush().unwrap();

        if now_count != 0 {
            if pins[now_count - 1].is_set_high() {
                pins[now_count - 1].set_low();
            }
        } else {
            if !pins[4].is_set_low() {
                pins[4].set_low();
            }
        }

    }
}