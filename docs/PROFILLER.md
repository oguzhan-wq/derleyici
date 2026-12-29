# Proje ayarları

Gerekirse proje kökünde UTF-8 kodlu bir `tezgah.json` oluşturun. Yoksa Tezgâh proje türünü dosya işaretleri üzerinden algılar. Bilinmeyen bir alan varsa plan hata verir; ayar yazım hatalarını sessizce yok saymaz.

Şema: [tezgah.schema.json](tezgah.schema.json) (editörde doğrulama için).

## Python veya Node

```json
{"profile":"python","entry":"src/main.py","name":"DepoSayim"}
```

Node CLI için `profile` değerini `node`, `entry` değerini `dist/cli.cjs` gibi bir giriş noktası yapın. Bağımlı çok dosyalı projede CommonJS paketini önceden üretin veya projeye yerel esbuild’i kurun. Native eklentiler, dosyadan şablon okuma ve dinamik import için proje düzeyinde ayrıca paketleme ayarı gerekebilir.

## Rust ve CMake

```json
{"profile":"rust","bin":"depo-sayim"}
```

Rust uygulamasında `bin`, Cargo’daki uygulama hedefinin adıdır. CMake için `profile` değeri `cmake`; birden çok uygulama varsa `bin` değeri CMake `add_executable` hedefinin adıdır. Verilen `OUTPUT_NAME` ile hedef adını karıştırmayın.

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
