# NXTrade

[English](README.md) | Bahasa Indonesia

Plugin trade item antar pemain anti-dupe untuk Pumpkin `0.3.0+`, dibuat oleh **JustSEMI**. Wajib menggunakan **`NXCore`**.

- Lisensi: MIT | Target: `wasm32-wasip3`
- Izin: `nxtrade:command` (default allow), `nxtrade:command.send` (allow), `nxtrade:command.accept` (allow), `nxtrade:command.deny` (allow), `nxtrade:command.cancel` (allow), `nxtrade:command.help` (allow), `nxtrade:command.reload` (OP level 2)
- Proteksi: GUI `9x6` read-only dengan reservasi slot (item tidak ditaruh ke peti bersama), pemblokiran klik/drag/drop/swap selama trade, verifikasi fingerprint NBT sebelum transfer, hitung mundur kunci setelah kedua pemain siap, rollback otomatis jika pengosongan slot gagal, dan log audit di `trade.log`.

## Perintah

Alias: `/nxtrade`, `/trade`

- `/nxtrade <player>`: mengirim permintaan trade
- `/nxtrade accept [player]` / `/nxtrade deny [player]`: menerima atau menolak permintaan
- `/nxtrade cancel`: membatalkan permintaan atau trade yang sedang berjalan
- `/nxtrade version` (`/nxtrade ver`) / `/nxtrade help`: menampilkan versi atau bantuan
- `/nxtrade reload`: memuat ulang `config.toml` (OP atau konsol)

## Config

Dibuat otomatis di `plugins/data/nxtrade/config.toml`. Bahasa default adalah `lang = "en"` (ubah ke `"id"` untuk Bahasa Indonesia). Atur batas waktu, durasi hitung mundur, jarak/dunia, blokir Creative, toggle shulker box, blacklist item, dan audit log, lalu jalankan `/trade reload`.

## Instalasi

```sh
cargo build --release --target wasm32-wasip3
```

Salin `nxtrade.wasm` dan `nxcore.wasm` ke `<server>/plugins/`, lalu restart Pumpkin.

## Kontribusi

Kontribusi, laporan bug, dan fork sangat terbuka. Silakan buka issue atau pull request jika ingin memperbaiki atau mengembangkan plugin ini.
