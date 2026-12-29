# Tek EXE: Windows ölçüm protokolü

Bu ölçüm, aynı Python uygulamasının aynı PyInstaller sürümü ve paketleme ayarlarıyla **doğrudan** ya da **Tezgâh Standart** üzerinden tek EXE üretilmesini karşılaştırır. Hızlı Deneme klasör paketi bu tabloya dahil değildir.

## Üç senaryo

1. **Temiz proje:** Her iki yöntemin kendi ayrı kaynak kopyası ve boş derleme dizini vardır. Python, PyInstaller ve aynı bağımlılıklar önceden kurulur; araç kurulum süresi derleme süresi değildir.
2. **Değişikliksiz tekrar:** Her yöntemin kendi çalışma dosyaları korunur. Sonuç dosyası tekrar bulunur ve çalıştırılır.
3. **Tek kaynak dosyası değişti:** Aynı değişiklik iki kopyaya da uygulanır. Üretilen EXE yeni beklenen sonucu vermiyorsa o ölçüm başarısızdır. Önceki EXE’nin varlığı başarı sayılmaz.

Araç ve terminal başlangıcından süreç kapanışına kadar geçen duvar süresi alınır. EXE’yi denemek, kurulum işini beklemek ve raporu yazmak bu süreye dahil değildir. Alt süreçler örneklenerek toplam CPU-saniye ve gözlenen en yüksek bellek toplanır. Bu bir sistem geneli RAM ölçümü veya kesin bir zirve değildir; örneklerin arasındaki çok kısa süreçler ölçüme girmeyebilir, paylaşımlı bellek süreçler arasında birden fazla sayılabilir. Tek çalıştırma sistem gürültüsünden etkilenir; birden fazla sıra, medyan ve ham sonuçlar birlikte kullanılmalıdır.

Buradaki sonuçlar aynı çıktı türünü kıyaslar. PyInstaller’ın kendi analiz önbelleği, her iki yönteme de uygulanır. Aynı araç argümanları kullanıldığında yalnızca Tezgâh arayüzü kullanmak, Python paketlemesini kendiliğinden hızlandırmaz.

## Kullanıcı verisi

Ölçüm sentetik ve atılabilir örnekle yapılır. Kişisel projeler, özel kaynaklar, şifreler ve okul verileri bu herkese açık depoya eklenmez. Gerçek projede tekrarlamak istersen kaynak ve loglar kendi bilgisayarında kalmalı; yalnızca süre ve cihaz bilgisi paylaşmak yeterlidir.

## 0.3 Windows referansı

[İki karşıt sırada yapılan Windows ölçümü](https://github.com/oguzhan-wq/derleyici/actions/runs/52554542369) Excel ve PNG üreten 12 çalıştırılabilir paket denedi. PyInstaller 6.22.3 ve Python 3.12.10 kullanıldı.

| Durum | Doğrudan | Tezgâh Standart | Doğrudan / Tezgâh tepe RSS |
|---|---:|---:|---:|
| Temiz | 10,04 sn | 9,39 sn | 129,2 / 133,0 MiB |
| Değişiklik yok | 0,57 sn | 0,61 sn | 77,0 / 80,4 MiB |
| Yardımcı modül değişti | 9,39 sn | 9,48 sn | 126,8 / 131,5 MiB |

Bu ölçümde sarmalayıcı, aynı PyInstaller ayarlarında tutarlı bir hız üstünlüğü göstermedi. Değişikliksiz tekrarın ana kazancı PyInstaller ara dosyalarından geliyor.

## 0.4 güncellik ve ZIP tekrar modu

Klasör derlemeleri, Python kaynaklarının içeriğine ve kullanılan ortam/ara dosya bilgilerine bakar. Dosya boyutu ve değiştirme zamanı eski hâliyle aynı kalsa bile kaynak değişmişse önceki PyInstaller ara çalışması yeni sonuç için kullanılamaz. Eski yayımlanmış dosyalar yerinde kalır. Ara dosya denetimi bozulursa geçersiz ara çalışma ayrı tutulur; sınırsız dosya taraması yapılmaz. Proje taraması 512 MiB/100.000 öğe, ara dosya taraması 2 GiB/65.536 öğe ile sınırlıdır; statik Python analizinin göremediği dinamik eklenti ve dış kod senaryoları yine proje paketleme ayarı gerektirebilir.

`--reuse-zip` yalnızca güvenilen Python ZIP’leri için açık bir tercihtir. ZIP32 tek disk biçimi, kaynak ve açılan içerik için 512 MiB, dosya başına 128 MiB, arşiv başına 20.000 giriş sınırı uygulanır. İlk kullanımda yeni çalışma alanı oluşturulur; aynı ZIP içeriğinin sonraki derlemesi kaynaklar ve ara dosyalar doğrulandığı sürece alanı tekrar kullanır. ZIP değişirse yeni alan açılır. Bu işleyiş yeniden derlemeyi atlamaz ve orijinal ZIP’i değiştirmez.

PYTHONPATH veya algılanan editable/dış Python yolu, bütün bağımlılık baytlarının aynı kapsamda doğrulanamadığını gösterir. Bu durumda aktarılan ZIP kaynakları doğrulanarak yeniden kullanılabilir, fakat PyInstaller ara çalışması yeniden kullanılamaz. Kurulu sıradan site-packages dosyalarını aynı paket sürümü ve tarihleriyle elle değiştiriyorsanız tam paket baytı denetimi garanti edilmez; bu durumda yeni bir sanal ortamla temiz derleme yapılmalıdır.
