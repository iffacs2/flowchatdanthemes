# Flowork Slint Desktop Shell

Shell desktop Flowork menggunakan Rust dan Slint 1.19.1 di atas compositor
Flowork berbasis Smithay. Shell ini mengelola panel, launcher, file manager,
tema spatial, dan aksi desktop; compositor tetap menangani jendela dan sesi
Wayland.

Jalankan dari root repository:

```sh
cargo run --manifest-path engine/flowork-slint-preview/Cargo.toml
```

Preview saat ini menampilkan tema spatial berlayer dengan header TopBar dan
panel AgentPanel dari tema baru. Pesan dikirim secara asynchronous ke CLI
`/usr/local/bin/mrflow` dalam format stream JSON; jawaban asli ditampilkan
langsung di panel. Sesi menyimpan ID engine agar percakapan dapat dilanjutkan.
Aktivitas tool ditampilkan ringkas dengan status berjalan/selesai/gagal;
reasoning internal dan keluaran mentah tool tidak ditampilkan.
Konten visual di dalam tag `<present title="...">...</present>` membuka popup
Presentation Stage native Spatial dengan kontrol zoom, salin, tutup, dan Escape;
payload presentasi tidak ikut ditampilkan sebagai teks chat biasa.
Tombol Chats juga memuat arsip
percakapan Mr. Flow dari `~/.flowork/history/chats/mrflow/*.jsonl` secara
read-only; chat baru tetap disimpan terpisah di konfigurasi preview. Voice
mengaktifkan keluaran TTS sekaligus mempertahankan teks jawaban sebagai subtitle.
Attach membuka pemilih file, sedangkan Screenshot menangkap layar dan menempelkannya
ke pesan berikutnya. Panel atas dan chat lama disembunyikan agar tidak menimpa tema.

Tema Spatial menjadi acuan visual utama shell. Palet midnight-blue/cyan dan
tipografi bersama didefinisikan di `ui/theme.slint`, lalu dipakai oleh
permukaan shell seperti file manager, menu kontekstual, status, dan dialog.

Backend desktop tetap tersedia; tema visual tidak menjalankan workflow menu.
Jendela preview tetap dikelola oleh compositor yang sedang digunakan.
Menu Start/applications, taskbar/window list, status, power/session, dan context
menu harus tetap memakai menu bawaan theme/desktop; jangan menggantinya dengan
menu Slint atau menu custom. Connector adalah satu-satunya pengecualian untuk
UI/menu custom.

Tema spatial Slint memakai layer gambar terpisah di `assets/spatial-theme/`.
`ui/components/spatial-scene.slint` dan `ui/components/menu-tree.slint`
menambahkan cahaya hover serta animasi buka/tutup menu; tombol workflow hanya
untuk visual dan tidak terhubung ke aksi backend. Saat menu ditutup, hanya
tombol hub yang tetap terlihat. SearchBar tema menerima input
dan menampilkan hasil dari launcher aplikasi yang sudah ada. Chat memakai CLI
Mr. Flow yang terpasang, sedangkan File Manager tetap tersedia di source. Tema
ini tidak memerlukan GTK maupun webview.
Permukaan translucent tetap punya warna dasar agar tetap terbaca tanpa blur
compositor.

Di desktop pengembangan, shell Spatial berjalan maximized pada work area agar
panel header native tetap berada di atasnya ketika area desktop diklik.

Untuk paket desktop OTA, executable release disimpan di direktori proyek sebagai
`flowork-slint-preview` (bukan di `target/`, yang memang dikecualikan dari mirror).
Updater membuat snapshot file lama sebelum mengganti executable; rollback delta
terakhir dapat dilakukan dengan `flowork-update --rollback`.

Pada mesin pengembangan Flowork, shell Spatial diaktifkan melalui user service
`flowork-spatial-desktop.service` yang dipanggil dari XDG Autostart setelah sesi
grafis siap. Untuk kembali ke desktop sebelumnya, tutup jendela dengan Alt+F4.
Untuk menonaktifkan autostart, hapus atau nonaktifkan
`~/.config/autostart/flowork-spatial-desktop.desktop`; tema lama tetap dipasang
sebagai fallback sampai tema Spatial dinyatakan stabil.
