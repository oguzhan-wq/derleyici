# Tezgâh mimarisi

Tezgâh kaynak dönüştürücü ya da kendine özgü ABI üreten derleyici değildir. Projeyi tanımlar, bilinen paketleme aracını seçer, çağrıyı yürütür ve gerçekten üretilmiş dosyayı raporlar.

## Akış

1. **Girdi:** Klasör veya ZIP. ZIP yeni bir çalışma klasörüne boyut ve yol sınırlarıyla açılır. Asıl arşiv yerinde kalır.
2. **Plan:** Proje işaretleri veya `tezgah.json` üzerinden profil seçilir. Birden çok güçlü işaret varsa otomatik tahmin yerine profil seçimi istenir. Plan proje kodunu çalıştırmaz.
3. **Derleme:** Derle düğmesi güven onayı ister. Çalıştırılacak program ve argümanlar ayrı değerlerdir; özel komutlar tek bir kabuk satırı olarak yorumlanmaz. Cargo ve Android Gradle Wrapper gibi araçların kendileri güvenilen proje kodu çalıştırabilir.
4. **Rapor:** Alt sürecin çıkış durumu, geçici ya da yeni çıktı bilgisi ve dosya yapısı denetlenir. Başarısız derleme önceki EXE/APK’yi yeni çıktı gibi göstermez. Paket biçimi kontrolü, güvenlik taraması veya cihaz kurulumu testi yerine geçmez.

## Hız nereden geliyor?

- Rust: Cargo aynı proje ve araç zincirinde geçerli çıktıları tekrar kullanır.
- Python: Analiz çalışma alanı proje klasöründe korunur; son paket yeni sonuç klasörüne yazılır.
- Android: Gradle daemon ve yapı önbelleği kullanılır. Değişmemiş paket doğrulaması Gradle’ın bildirdiği durumla ilişkilidir.
- CMake: Ayrı yapı dizini ve File API hedef bilgisi kullanılır; uygun hedefin değişen kaynakları yeniden derlenir.
- Node: Tek dosya paketleme için doğrudan Node SEA komutu kullanılır; gerekiyorsa yerel esbuild önce giriş noktasını paketler.
- ZIP: Arşivler bağımsız klasörlere açılır. Tekrarlanan geliştirmede kaynak klasörünü seçmek yerel artımlı derleme açısından daha uygundur.

Aynı kaynak ve yerel önbellek şartlarında soğuk/ılık denemeleri ayrı ölçün. İlk bağımlılık indirmesi, antivirüs, SDK, proje büyüklüğü ve disk erişimi ölçümü etkiler.

## Durdurma ve aşama ölçümü

Masaüstü penceresi, yalnızca o derlemeye ait özel bir iptal işareti gönderir. Windows’ta alt araç, uygulamaya ait bir Job Object içine alındıktan sonra başlar. Linux’ta komut ayrı süreç grubunda yürür. İptalde başarı çıktısı üretilmez; kaynak dosyaları ve önceki başarılı çıktılar silinmez. İptal istenebilen Android derlemelerinde Gradle kalıcı daemon kullanılmaz. Aşama süreleri, alt aracı çalıştırıp çıkışını almaya kadar geçen süredir; ağ veya disk de bu sürenin parçası olabilir.

Python, Node.js, Go ve hızlı APK kopyaları için her çalıştırmaya ayrı bir çıktı klasörü açılır. Hata veya iptalde yalnızca o iş için açılan klasör, dosya sistemi kimliği hâlâ aynıysa temizlenir. Kimlik doğrulanamazsa, klasör değiştirilmişse veya işlem engellenirse günlükte uyarı görünür. Bu temizlik eski paketleri, Gradle'ın kendi çıktılarını, Cargo/CMake çalışma dizinlerini ya da özel komutların yazdığı dosyaları kapsamaz. Hızlı APK kopyasında iptal, büyük dosyalar aktarılırken de denetlenir. Doğrulama ve son iptal kontrolünden sonra tamamlanan iş, geç gelen durdurma isteğiyle iptal edilmiş sayılmaz.

## Deneme çıktısı dağıtım çıktısı değildir

Standart mod mevcut araç argümanlarını korur. Hızlı Deneme farklı amaçla çalışır: Rust dev, CMake Debug, Python uygulama klasörü ve Android debug. Standart ve Hızlı Deneme sonuçları farklı çalışma/çıktı yollarına ayrılır; yapılandırma ve önbellek bilgileri birbirine karışmaz. Windows’ta debug derlemesi ilgili derleyicinin debug çalışma zamanına ihtiyaç duyabilir. Deneme modunda hız ve boyut farkı gerçek iş yüküne göre ölçülmelidir.

## Kaynak bütçesi

Rust, CMake ve Gradle için iş sayısı sınırlanır. Ekonomi seçeneği en çok iki işçi ister; CMake/Cargo/Gradle desteklemediği alt araçlar kendi kurallarını uygulayabilir. Windows alt süreçleri düşük öncelikle başlatılır. Bu mekanizma bilgisayarı hiç yormama veya 10 saniye garantisi vermez.

## Destek sınırları

Python, Node, Rust ve C/C++ kaynakları salt paketleme ile Android uygulamasına dönüşmez. APK için Android hedefi olan proje veya o hedefe uygun özel bir paketleyici gerekir. PyInstaller’ın dinamik import ve uygulama verilerinde ek ayar gerektirebildiği gibi, Node SEA’nın da her proje modül düzenini tek başına desteklemesi beklenmez. Özel profilde araç seçimi ve imzalama proje sahibinde kalır.

## Sorun bildirme

Profil, işletim sistemi, aracın sürümü ve hata satırıyla bildirin. Proje sırları veya günlükteki erişim anahtarlarını paylaşmayın. Hata kaynağını gizlemek yerine mümkün olan en küçük derlenebilir örnekle tekrar deneyin.
