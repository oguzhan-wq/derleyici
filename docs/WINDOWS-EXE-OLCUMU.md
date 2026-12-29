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
