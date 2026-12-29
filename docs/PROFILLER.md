# Proje ayarları

Gerekirse proje kökünde UTF-8 kodlu bir `tezgah.json` oluşturun. Yoksa Tezgâh proje türünü dosya işaretleri üzerinden algılar. Bilinmeyen bir alan varsa plan hata verir; ayar yazım hatalarını sessizce yok saymaz.

Şema: [tezgah.schema.json](tezgah.schema.json) (editörde doğrulama için).

## Python veya Node

```json
{"profile":"python","entry":"src/main.py","name":"DepoSayim"}
```

Node CLI için `profile` değerini `node`, `entry` değerini `dist/cli.cjs` gibi bir giriş noktası yapın. Bağımlı çok dosyalı projede CommonJS paketini önceden üretin veya projeye yerel esbuild’i kurun. Native eklentiler, dosyadan şablon okuma ve dinamik import için proje düzeyinde ayrıca paketleme ayarı gerekebilir.

## Python: hızlı sıkıştırma

```json
{"profile":"python","entry":"main.py","name":"Siparis","python_compression":"fast"}
```

**Standart** modda tek dosya üretmeye devam eder. Tezgâh, PyInstaller’ın iki arşivinde de zlib düzeyini 1’e indirir. Özellikle büyük paketlerde ilk derleme ve kod değişikliği sonrası paketleme kısalabilir; dosya büyüyebilir. Bağımlılık analizi atlanmaz. **Hızlı deneme** modunda proje sıkıştırma ayarı uygulanmaz, çıktı yine klasördür.

Komut satırında `plan` ve `build` için `--python-compression fast` veya `--python-compression standard` seçimi proje ayarından önceliklidir. Bayrak yalnızca Python profilinin **Standart** modunda geçerlidir. `standard`, PyInstaller’ın kendi sıkıştırma düzeylerini kullanır ve bu işlem için dış sıkıştırma değişkenini kaldırır. Bayrağı ve `python_compression` alanını kullanmazsanız mevcut ortam ayarı korunur. Tezgâh sistem ayarını değiştirmez. Seçim ve etkin sıkıştırma düzeyi, eski paketlerin yanlışlıkla kullanılmaması için ara dosya denetimine dahildir. Planı görüntülemek Python çalıştırmaz. Derlemede, etkin Python ortamındaki [PyInstaller arşiv yazıcılarının](https://github.com/pyinstaller/pyinstaller/blob/v6.22.3/PyInstaller/archive/writers.py) ayarı desteklediği kontrol edilir. Destek doğrulanamazsa işlem açıklayıcı hatayla durur. Denenen sürüm: PyInstaller 6.22.3.

Karşılaştırma için temiz bir Python 3.12 sanal ortamında `ci/python_fixture/requirements.txt` dosyasındaki paketleri kullanın:

```text
python ci/benchmark_python_compression.py --cli target/release/tezgah.exe --rounds 2 --report python-compression.json
```

Deney, iki ayarı ayrı geçici dizinlerde dönüşümlü sırayla dener. Her çıktıyı kaynaklardan ayrı çalıştırır; yardımcı modül değişince Excel hesaplarını, görselin tüm piksellerini ve paket içindeki ana betiğin sıkıştırmasını kontrol eder. Windows ve Linux sürelerini birbirine karıştırmayın.

## Python: paket dosyaları ve dinamik modüller

```json
{
  "profile": "python",
  "entry": "main.py",
  "name": "Siparis",
  "python_data": [
    {"source": "assets/fiyat.csv", "dest": "assets"}
  ],
  "python_hidden_imports": ["uygulama.rapor"]
}
```

`source` proje köküne göre mevcut bir dosyadır; klasör, dış yol ve bağlantı paketlenmez. `dest` paket içindeki klasördür; dosya adını değiştirmez. Örnekte uygulama dosyayı `Path(__file__).resolve().parent / "assets" / "fiyat.csv"` üzerinden açabilir. `python_hidden_imports` kurulmuş veya proje içerisindeki modülleri analiz listesine ekler; bağımlılık yüklemez.

Açık veri dosyaları, derleme sırasında doğrulanmış ayrı kopyalardan paketlenir. Bu paketlerde ara PyInstaller çalışması yeniden kullanılmadığı için tekrarlı ZIP hız ölçümleri aynı şekilde geçerli değildir. Derleme çıktısı üretilmeden önce belirtilen ek dosya doğrulanır.

Yalnızca dağıtılmasını istediğin dosyaları açıkça yaz. Anahtarlar, gizli ortam dosyaları ve kişisel veriler paket listesine eklenmemelidir. [PyInstaller çalışma zamanı dosya yolları](https://pyinstaller.org/en/stable/runtime-information.html).

## Rust ve CMake

```json
{"profile":"rust","bin":"depo-sayim"}
```

Rust uygulamasında `bin`, Cargo’daki uygulama hedefinin adıdır. CMake için `profile` değeri `cmake`; birden çok uygulama varsa `bin` değeri CMake `add_executable` hedefinin adıdır. Verilen `OUTPUT_NAME` ile hedef adını karıştırmayın.

### CMake için isteğe bağlı Ninja

```json
{"profile":"cmake","cmake_generator":"ninja"}
```

Ninja, CMake ve uygun bir C/C++ derleyicisi önceden kurulmuş olmalı. **Araçları denetle** veya `tezgah doctor` ile Ninja'nın PATH üzerinde bulunup bulunmadığını kontrol edin. Windows'ta MSVC kullanıyorsanız normal Başlat kısayolu derleyici ortamını yüklemeyebilir. Visual Studio'nun **x64 Native Tools Command Prompt** penceresinden, kurulum yolunu değiştirmediyseniz şu komutla açın:

```bat
"%LOCALAPPDATA%\Programs\Tezgah\tezgah-masa.exe"
```

`cmake_generator` alanını kaldırdığınızda CMake yeniden kendi varsayılanını kullanır.

Ninja, Hızlı Deneme ve ccache birleşimleri ayrı yapı dizinleri kullanır. Ninja için uygulama çıktısı o derlemenin kendi dizininde kalmalıdır. Projede sabit bir ortak çıktı yolu varsa `RUNTIME_OUTPUT_DIRECTORY` ayarını `${CMAKE_BINARY_DIR}/bin` gibi bir dizine göre tanımlayın veya varsayılan üreticiyi kullanın. Hız ve bellek kullanımı projeye göre değişir.

## Go

```json
{"profile":"go","entry":"cmd/merhaba","name":"Merhaba"}
```

Go 1.18+ ve bir go.mod dosyası gerekir. Kök dizinde package main varsa entry gerekmez. Bir modülün içindeki cmd klasörü seçilebilir; yollar proje kökü içinde kalmalıdır. Go profilinde yalnız Standart mod bulunur. Bağımlılıkları mevcut Go araç zinciri çözer; uygun araç zinciri yerelde kurulu olmalıdır. Uygulama olmayan Go kitaplıkları EXE sonucu olarak gösterilmez.

## Android

```json
{"profile":"android","module":"app","variant":"debug"}
```

Android Gradle Wrapper, uygun Java ve Android SDK gerekir. Debug APK deneme içindir; kurumsal veya mağaza dağıtımı için uygulamanın release imzalama ayarlarını kullanın.

## Başka bir dil veya araç

```json
{
  "profile":"custom",
  "command":"rustc",
  "args":["-O","main.rs","-o","merhaba.exe"],
  "outputs":["merhaba.exe"]
}
```

Her argüman ayrı JSON değeri olmalı. Bu özellik terminal satırı veya kabuk yönlendirmesi değerlendirmez. Göreli çıktı yolları proje köküne göredir. Kaynağı ve kullanılan araçları tanımıyorsanız çalıştırmayın.
