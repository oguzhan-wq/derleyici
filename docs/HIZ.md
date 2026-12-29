# Hızı nasıl ölçüyoruz?

**Tezgâh’ın kendisi bir dil derleyicisi değil.** Aynı araç zinciri, aynı makine ve aynı işçi sayısıyla temiz projeyi ve artımlı derlemeyi ayrı ölçüyoruz. Bu süreler büyük uygulamalara veya başka bilgisayarlara genellenmez.

- **Temiz proje:** Derleme dizini yok. Araçlar kurulu ve gerekiyorsa bağımlılık indirmeleri daha önce yapılmış olabilir.
- **Değişikliksiz tekrar:** Aynı kaynak ve aynı derleme dizini. Araç mevcut çıktının geçerli olduğuna karar verebilir.
- **Tek kaynak değişikliği:** Başarılı önceki derlemeden sonra tek bir C++ kaynak dosyası değiştirilir. Yeni EXE’nin davranışının gerçekten değiştiği doğrulanır.
- **İşçi sayısı:** 1–2 işçi düşük sistem yükünü amaçlar. Daha çok işçi bazı büyük ilk derlemelerde daha hızlı olabilir; bellek ve disk kullanımını da artırabilir.

## 0.1.1 doğrulanmış örnekler

| Örnek | İlk çalışma | Değişikliksiz tekrar |
|---|---:|---:|
| Rust (Windows) | 0,272 sn | 0,055 sn |
| Python/PyInstaller (Windows) | 8,732 sn | 0,657 sn |
| Node SEA (Windows) | 0,819 sn | 1,094 sn |
| CMake/C++ (Windows) | 11,224 sn | 0,772 sn |
| Android debug APK (Ubuntu) | 5,643 sn | 0,726 sn |

[0.1.1 GitHub Actions kaydı](https://github.com/oguzhan-wq/derleyici/actions/runs/52544120381). Sonuç çalıştırma veya APK imza kontrolü süreye dahil değil. Node örneğinin ikinci ölçümü ilkinden daha uzundu; önbelleğin her araçta fayda sağladığı varsayılmıyor.

## Aynı Python ZIP'inin tekrarı

[Windows ölçümünde](https://github.com/oguzhan-wq/derleyici/actions/runs/52556196931) küçük örneğin ikinci tek-EXE paketlemesi 9,32 → 0,72 saniyeydi. NumPy, pandas ve Matplotlib kullanan ~48 MB'lık EXE örneğinde [38,32 → 1,38 saniye](https://github.com/oguzhan-wq/derleyici/actions/runs/52559192964) ölçüldü. Bu ikinci deneyde ZIP değiştiğinde paketleme 37,79 saniyeydi. İki testte EXE'ler bağımsız dizinlerde çalıştırıldı.

Bu hızlanma yalnızca **aynı arşivin** opt-in tekrarına aittir. İlk derleme, değişen ZIP, kaynak kapsaması doğrulanamayan dış bağımlılıklar ve ayrıca bildirilen `python_data` dosyalarının taze paketlenmesi için bu süreyi beklemeyin.

## C++ işçi sayısı

[97 kaynaklı Windows ölçümünde](https://github.com/oguzhan-wq/derleyici/actions/runs/52558768366) 1, 2 ve 4 işçiyle temiz derleme medyanları 36,14; 21,87 ve 21,80 saniyeydi. Bu örnekte 2 işçi 4'e yakın performans verdi. Sıralı derleme, çoklu projeleri aynı anda çalıştırmaz; tek projedeki işçi sınırı yine ilgili derleme aracına aittir.
