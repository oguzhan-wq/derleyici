# SQLite ile Hızlı Deneme karşılaştırması

Bu deney için SQLite’ın resmi kaynak arşivini ayrı olarak edin. Örnek ölçümde [SQLite 3.50.4 kaynakları](https://sqlite.org/releaselog/3_50_4.html) kullanıldı. Arşivde sqlite3.c ve sqlite3.h bulunan amalgamation paketi seçilmeli. Tezgâh veya bu betik kullanıcı projesi, SDK ya da kaynak kodu kendiliğinden indirmez.

```text
python olcum/sqlite-profilleri.py /tam/yol/tezgah /tam/yol/sqlite-amalgamation-3500400.zip --jobs 2
```

CMake, C derleyicisi ve Python gerekir. Betik iki ayrı geçici proje oluşturur, tezgah build'i çalıştırır, üretilen her ikiliyi üç kez koşturur ve bilinen bir SQL toplamıyla sonucu denetler. Temiz derleme süresi, sonuç boyutu ve çalışan uygulamanın süre medyanı ayrı raporlanır. Ölçüm sırasının etkisini kontrol etmek için ikinci çalıştırmada `--first standard` seçilebilir. Debug çıktısı, release çıktısıyla aynı hız veya boyuta sahip olmak zorunda değildir. Ölçüm yalnızca bu iş yükü içindir.
