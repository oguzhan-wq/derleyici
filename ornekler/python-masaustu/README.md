# Sarf Defteri

Bir atölyenin malzeme listesini tutan küçük bir Tkinter uygulaması. Veriler SQLite’a yazılır. Hem arayüz hem de veritabanı kitaplığı Python 3.12’nin standart kurulumundan gelir.

    python .\ornekler\python-masaustu\main.py
    .\target\release\tezgah.exe build --project .\ornekler\python-masaustu --profile python --trusted --mode standard

Derlemede Python’un Tcl/Tk desteği ve aynı Python ortamında PyInstaller 6 gerekli. Çıkan SarfDefteri.exe tek dosyadır. Normal kullanımda veri %LOCALAPPDATA%\SarfDefteri\sarf.sqlite3 içinde kalır.

## Doğrulama

    python -B -m unittest discover -s .\ornekler\python-masaustu -p test_model.py
    python -B .\ornekler\python-masaustu\verify_package.py .\target\release\tezgah.exe

Paket testi kaynakların bir kopyasını Tezgâh’la **Standart** kipte derler. Yalnız EXE’yi boş bir dizine taşır ve --smoke seçeneğiyle gerçek pencereyi açar. Kaydet ve Sil düğmelerini çalıştırır, hatalı adedi reddeder, tabloyu okur, SQLite’ı kapatıp yeniden açar ve sonucu karşılaştırır. Test verileri ayrı, geçici bir veritabanına yazılır. Var olan bir raporun üzerine yazılmaz. Bu test bir paket uyumluluğu denetimidir; hız karşılaştırması değildir.
