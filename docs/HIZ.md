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
