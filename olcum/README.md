# SQLite ile Hızlı Deneme karşılaştırması

Bu deney için SQLite’ın resmi kaynak arşivini ayrı olarak edin. Örnek ölçümde [SQLite 3.50.4 kaynakları](https://sqlite.org/releaselog/3_50_4.html) kullanıldı. Arşivde sqlite3.c ve sqlite3.h bulunan amalgamation paketi seçilmeli. Tezgâh veya bu betik kullanıcı projesi, SDK ya da kaynak kodu kendiliğinden indirmez.

```text
python olcum/sqlite-profilleri.py /tam/yol/tezgah /tam/yol/sqlite-amalgamation-3500400.zip --jobs 2
```

CMake, C derleyicisi ve Python gerekir. Betik iki ayrı geçici proje oluşturur, tezgah build'i çalıştırır, üretilen her ikiliyi üç kez koşturur ve bilinen bir SQL toplamıyla sonucu denetler. Temiz derleme süresi, sonuç boyutu ve çalışan uygulamanın süre medyanı ayrı raporlanır. Ölçüm sırasının etkisini kontrol etmek için ikinci çalıştırmada `--first standard` seçilebilir. Debug çıktısı, release çıktısıyla aynı hız veya boyuta sahip olmak zorunda değildir. Ölçüm yalnızca bu iş yükü içindir.

## 1, 2 ve 4 derleme işçisini karşılaştırma

```text
python olcum/isci-butcesi.py /tam/yol/tezgah --units 48 --rounds 2 --workers 1 2 4
```

Python ortamında psutil kurulu olmalı. Her senaryo ayrı temiz CMake projesinde aynı kaynağı derler ve aynı sonucu aldığına bakar. İkinci tur sıra tersine çevrilir. Duvar süresi ile örneklenmiş süreç ağacı RSS ve CPU toplamı ayrı raporlanır. Daha fazla işçi her koşulda daha hızlı değildir; amaç hız ve bellek arasındaki takası görünür kılmaktır.
