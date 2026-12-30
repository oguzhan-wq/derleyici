# Tezgâh 0.7.4

Tezgâh, proje türünü algılayan yerel bir derleme ve paketleme yöneticisidir. Kendi derleyicilerini icat etmez; yerelde kurulu araçları çalıştırır. Proje içeriğini sunucuya yüklemez. Derleme aracı kendi bağımlılıklarını indirmeye çalışabilir.

1. Kurulumdan sonra Başlat menüsünden **Tezgâh**’ı aç.
2. Kaynak klasörünü veya ZIP dosyasını pencereye bırak.
3. **Otomatik** profilde derleme türünü seç. **Standart** mevcut proje davranışını korur; **Hızlı Deneme** dağıtım için değil, hızlıca çalıştırıp görmek içindir. Gerekirse araç denetiminden eksik olanı öğren.
4. Başarılı derlemede çıktı yolu, günlüğünde ise her aşamanın süresi gösterilir.
5. Gerekirse **Durdur** veya **F8**. İptal tamamlanmadan başarı gösterilmez. Hatada asıl araç çıktısı korunur.

## Destek

| Proje | Derleme aracı | Çıktı |
|---|---|---|
| Rust uygulaması | Cargo, proje araç zinciri | Windows’ta EXE |
| Python uygulaması | Python + o Python ortamında PyInstaller | Windows’ta EXE |
| JavaScript CLI | Node ≥25.5 ve gerektiğinde yerel esbuild | Windows’ta Node SEA EXE |
| C/C++ uygulaması | CMake + uygun C/C++ araç zinciri | Windows’ta EXE |
| Go uygulaması | Go araç zinciri ve go.mod | Windows’ta EXE |
| Android uygulaması | Projenin Gradle Wrapper’ı, JDK, Android SDK | APK (varsayılan debug) |
| Başka araç | `tezgah.json` içinde komut, argümanlar ve çıktı yolları | Projeye göre |

APK üretmek, herhangi bir masaüstü projesini Android’e taşımak değildir. Python ve Node masaüstü projelerinin Android’e derlenebilmesi için Android’e uygun proje yapısı veya özel paketleyici gerekir. Geçersiz kaynak sessizce değiştirilmez ve başarısız iş başarılı sayılmaz. İmzalı dağıtım için ilgili platformun imzalama süreci ayrıca gerekir.

### Python uygulamasının ek dosyaları

Şablon, CSV veya görsel gibi gerekli proje dosyalarını `tezgah.json` içindeki `python_data` listesinde tek tek yaz. Uygulama içinden adı dinamik seçilen modüller için `python_hidden_imports` kullan. [Python paket profili ve örnek](docs/PROFILLER.md).

### Aynı Python ZIP’ini yeniden derleme

**Python ZIP çalışma alanını yeniden kullan** seçeneği başlangıçta kapalıdır. Açınca aynı ZIP içeriği için doğrulanmış yerel çalışma alanı ve PyInstaller ara dosyaları tekrar kullanılabilir. Sonucun yeniden üretildiği doğrulanır; eski EXE yeniymiş gibi gösterilmez. ZIP içeriği değişirse başka bir çalışma alanı kullanılır. Aktarılan kaynak dosyalarını elle düzenlemek istersen normal bir kaynak klasörünü seç. Seçenek Android, Node, Rust ve özel tarifler için uygulanmaz.

Ayrıntılı süre raporunu **Raporu kopyala** ile sen alırsın. Rapor kaynak yolu ve ham derleme günlüğü içermez. Başarısız veya iptal edilen bir derlemenin önceki başarısı, mevcut sonuçtan ayrı etiketlenir.

**Yalnız güvendiğin projeyi derle.** Build adımı proje betiklerini çalıştırabilir. ZIP açılımı ayrı bir kullanıcı dizininde gerçekleşir; kaynak ZIP’e yazılmaz. Orijinal kaynak klasörü seçildiğinde Cargo/Gradle gibi araçlar o projenin normal çıktı ve önbellek dosyalarını oluşturur.

## Hızlı Deneme neyi değiştiriyor?

- Rust ve CMake: Ayrı debug çıktısı. Derleme genellikle daha kısa, çalışan uygulama daha yavaş veya daha büyük olabilir.
- Python: Çalıştırılabilir dosya, gerekli kitaplıklarıyla bir klasöre yazılır. Tek EXE gerekiyorsa Standart seç.
- Android: Yalnız debug; proje zaten debug ise hız farkı vaat edilmez.
- Node, Go ve özel tarif: Hızlı Deneme desteklenmez.

## Yerel disk durumu

`tezgah cache --project "C:/Projeler/Ornek"` yalnız proje içindeki çalışma, derleyici önbelleği ve yayımlanan çıktı boyutlarını okur. Dosya içeriklerini değiştirmez veya silmez, proje kodu çalıştırmaz ve sistem geneli önbelleklerine bakmaz. Çok büyük bir dizinde ölçüm kısmi olarak işaretlenebilir.

## Dosyayı çalıştırmadan doğrulama

`tezgah verify --file "C:/Indirilenler/Uygulama.exe" --sha256 BEKLENEN_OZET`

EXE veya APK dosyasının temel yapısı ve sağlanan SHA-256 değeri kontrol edilir. Özet vermezsen mevcut özet hesaplanır. Dosya çalıştırılmaz. Bu kontrol dijital imza doğrulaması veya güvenlik taraması değildir.

## Komut satırı

```text
tezgah doctor
tezgah plan --project "C:\Projeler\Ornek" --profile auto
tezgah build --project "C:\Projeler\Ornek" --profile auto --trusted
tezgah build --project "C:\Projeler\Ornek" --profile rust --mode quick --trusted
```

`--trusted` yalnız kaynağı ve proje betiklerini tanıdığında kullan. Ayrıntılı ayarlar için kaynak paketindeki örneklere bak.

Ekonomi seçeneği desteklenen araçların eşzamanlı iş sayısını en çok ikiye düşürür. Tam işlemci veya bellek kısıtlaması değildir.

İlk derleme, bağımlılıkları indirmesi veya yerel önbelleği doldurması gerektiğinde daha uzun sürebilir. Hız proje, araç zinciri, disk ve önceki derlemelere bağlıdır.

### C/C++: Ninja ve yerel önbellek (isteğe bağlı)

CMake projesinde Ninja istiyorsan `tezgah.json` içine `"cmake_generator": "ninja"` ekle. Bu seçenek kurulu bir Ninja ve derleyici ortamı gerektirir. [CMake ayarı ve çıktı dizinleri](docs/PROFILLER.md).

Mevcut ccache kurulumuyla CMake’in Ninja veya Makefiles üreticisini kullanıyorsan komuta `--compiler-cache ccache` ekleyebilirsin. Önbellek proje klasörünün altında tutulur; Visual Studio üreticisinde bu seçenek yoktur. Windows’ta Ninja kullanan derleyici ortamı ve uygun C/C++ araç zinciri gerekir.


## Eksik araçları hazırlama

Kaynağı seçtikten sonra **Eksikleri hazırla** kutusunu aç. **Planı gör** sadece denetler; dosyanı çalıştırmaz, paket indirmez. **Derle** komutu güven onayından sonra bu hazırlığı uygular.

- **Python:** Mevcut Python 3 üzerinden ayrı bir kullanıcı ortamı kurar. PyInstaller’ı ve proje kökündeki desteklenen `requirements.txt` satırlarında bildirilen paketleri kurar. Paket listesi yoksa yalnız PyInstaller hazırlanır; kaynak kodundaki içe aktarmalardan paket adı tahmin edilmez. Bu özellik Python yorumlayıcısını kurmaz.
- **Android:** Projenin Gradle ve Android eklentisini inceleyip uyumlu yerel JDK’yı seçer. Tanınan Windows x64 projelerinde desteklenen JDK gerekirse Tezgâh alanına indirilebilir. Android SDK platformları ve lisans onayı ayrı kalır.
- **Rust, Go, Node.js, CMake/C++ ve özel komut:** Gerekli araçlar önceden denetlenir. Proje için gelişigüzel kurucu çalıştırılmaz. Derleme onayından sonra Cargo, Go veya Gradle gibi mevcut araçlar kendi bağımlılıklarını indirebilir.

Komut satırı: `tezgah plan --project KAYNAK --prepare-deps` veya `tezgah build --project KAYNAK --prepare-deps --trusted`. Sistem PATH’i değiştirilmez.
