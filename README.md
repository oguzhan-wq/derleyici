# Tezgâh

Rust ile yazılmış yerel Windows derleme konsolu. Bir kaynak klasörü veya ZIP bırakın; proje türünü algılayın, çalışacak planı görün ve oluşan paketin konumunu alın.

**Mevcut araçlara dayanır:** Cargo, PyInstaller, Node SEA, CMake, Go ve Android Gradle Wrapper. **Hızlı Deneme** desteklenen profillerde ayrı test çıktısı verir. Yeni türler için ayrı komut ve argümanlardan oluşan `tezgah.json` profili tanımlanabilir. İlk çalıştırmada bağımlılık çözümü ve SDK/araç kurulumu zaman alabilir. Hatalı kaynak otomatik değiştirilmez.

- [Hızlı başlangıç ve araç gereksinimleri](BASLA.md)
- [Mimari](docs/MIMARI.md), [profil ayarları](docs/PROFILLER.md) ve [hız ölçümleri](docs/HIZ.md) ve [Windows tek EXE ölçüm protokolü](docs/WINDOWS-EXE-OLCUMU.md)
- [Güvenilen projeleri sıralı derleme](docs/SIRALI-DERLEME.md)
- [Örnek projeler](ornekler) ve [ölçüm betikleri](olcum)
- [Doğrulanmış Windows kurulum çıktıları](../../actions)

Windows x64 kurulum dosyası başarılı Actions çalıştırmasındaki **Artifacts** bölümünde. Kurulumu kullanıcı hesabına yapar; kaynakları yalnızca güvendiğinizde derleyin.

## Kaynaktan derleme

`cargo test --locked` ve `cargo build --release --locked --bins`. Windows’ta masaüstü uygulaması `tezgah-masa.exe` aynı klasördeki `tezgah.exe` ile çalışır. Kurulum betiği `installer/Tezgah.nsi` (NSIS 3).
