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

- **Plan:** `tezgah batch --file kuyruk.json --plan`. Proje kodu çalışmaz. ZIP içindeki proje türünü incelemek için geçici bir aktarım alanı oluşabilir.
- **Derle:** `tezgah batch --file kuyruk.json --trusted`. Listede bulunan kaynaklara güveniyorsan kullan.
- **Hata:** Varsayılan olarak ilk hatadan sonra listedeki kalan işler başlamaz. `--continue-on-error` bağımsız projeleri denemeye devam eder ama başarısız iş varsa genel sonuç hata verir.
- **İzleme:** `--json` eklenince her öğe ve toplu sonuç ayrı kaydedilir. Yayımlanmış önceki dosyalar yeni başarı olarak gösterilmez.
- **İptal:** Otomasyonda `--cancel-file <yol>` kullanılabilir. Derleme başlarken dosya olmamalı; çalışırken oluşturulması, çalışan işi durdurup sıradakileri atlatır.

Kuyruk, dil derleyicisinin çalışma biçimini değiştirmez. Rust, Go, Python, CMake ve Android profilleri yine kendi araçlarını gerektirir. Paketlemenin hazırlığını ve tamamlanan işleri bir araya getirir; bu işlemin esas yararı başında beklememek ve bilgisayarı birden fazla derlemeyle aynı anda doldurmamaktır.
