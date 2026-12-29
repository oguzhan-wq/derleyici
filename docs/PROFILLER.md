# Proje ayarları

Gerekirse proje kökünde UTF-8 kodlu bir `tezgah.json` oluşturun. Yoksa Tezgâh proje türünü dosya işaretleri üzerinden algılar. Bilinmeyen bir alan varsa plan hata verir; ayar yazım hatalarını sessizce yok saymaz.

Şema: [tezgah.schema.json](tezgah.schema.json) (editörde doğrulama için).

## Python veya Node

```json
{"profile":"python","entry":"src/main.py","name":"DepoSayim"}
```

Node CLI için `profile` değerini `node`, `entry` değerini `dist/cli.cjs` gibi bir giriş noktası yapın. Bağımlı çok dosyalı projede CommonJS paketini önceden üretin veya projeye yerel esbuild’i kurun. Native eklentiler, dosyadan şablon okuma ve dinamik import için proje düzeyinde ayrıca paketleme ayarı gerekebilir.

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

CMake projesi destekliyorsa `tezgah.json` içine `"cmake_generator": "ninja"` ekleyebilirsin. Ninja ve uygun C/C++ derleyicisi daha önce kurulmuş ve çalıştığın oturumun PATH ayarında olmalıdır. Windows'ta MSVC kullanıyorsan Tezgâh'ı x64 Visual Studio geliştirici ortamından başlat. Bu seçim varsayılanı değiştirmez ve mevcut CMake önbelleğine yazmaz: Ninja, Hızlı Deneme ve ccache birleşimleri ayrı yerel çalışma alanları kullanır. Süre ve bellek kazancı projeye bağlıdır.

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
