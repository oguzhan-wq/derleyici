# Sıralı derleme

Birden fazla **güvendiğin yerel projeyi** sırayla derlemek için tek bir JSON listesi kullanabilirsin. Program projeleri aynı anda başlatmaz. Her projenin işçi sayısını ayrıca seçebilirsin.

```json
{
  "projects": [
    {"path":"araclar/rapor","profile":"rust","mode":"standard","jobs":1},
    {"path":"paketler/sayim.zip","profile":"python","mode":"standard","jobs":2}
  ]
}
```

Yollar JSON dosyasının bulunduğu klasöre göre hesaplanır. Listede en çok 12 proje bulunabilir. Bir projeyi iki kez yazmak veya listenin bulunduğu klasörün dışına çıkmak kabul edilmez.

- **Plan:** `tezgah batch --file kuyruk.json --plan`. Proje kodu çalışmaz. ZIP planı geçici bir aktarım alanında incelenir; iş bitince bu alan kaldırılır.
- **Derle:** `tezgah batch --file kuyruk.json --trusted`. Listede bulunan kaynaklara güveniyorsan kullan.
- **Hata:** Varsayılan olarak ilk hatadan sonra listedeki kalan işler başlamaz. `--continue-on-error` bağımsız projeleri denemeye devam eder ama başarısız iş varsa genel sonuç hata verir.
- **İzleme:** `--json` eklenince her öğe ve toplu sonuç ayrı kaydedilir. Yayımlanmış önceki dosyalar yeni başarı olarak gösterilmez.
- **İptal:** Otomasyonda `--cancel-file <yol>` kullanılabilir. Derleme başlarken dosya olmamalı; çalışırken oluşturulması, çalışan işi durdurup sıradakileri atlatır.

Kuyruk, dil derleyicisinin çalışma biçimini değiştirmez. Rust, Go, Python, CMake ve Android profilleri yine kendi araçlarını gerektirir. Paketlemenin hazırlığını ve tamamlanan işleri bir araya getirir; bu işlemin esas yararı başında beklememek ve bilgisayarı birden fazla derlemeyle aynı anda doldurmamaktır.

Windows varsayılan kurulumunda komut PATH’e eklenmez. PowerShell’den şöyle planlayabilirsin:

```powershell
& "$env:LOCALAPPDATA\Programs\Tezgah\tezgah.exe" batch --file ".\kuyruk.json" --plan
```

Planı gördükten sonra, proje kaynaklarına güveniyorsan `--plan` yerine `--trusted` yaz. Kuyruk yerel disk içindir; proje yolları bağlantı olmamalı ve Windows dosya sistemi dosya kimliklerini desteklemelidir.

Standart Rust kuyruk girdileri derleme ara dosyalarını kendi proje klasörlerindeki `.tezgah/cargo-batch` altında tutar. Böylece ortak bir Cargo hedef yolu tanımlı olsa bile aynı çalıştırılabilir ada sahip iki ayrı proje birbirinin sonucunu kullanmaz. Bu ilk kuyruk derlemesinde yeni bir yerel önbellek oluşabilir; sonraki çalıştırmalar onu yeniden kullanır.
