#!/bin/sh
# Sentetik ölçüm. Kullanım: ./eval.sh [tune|eval] [çalışma dizini]
# `tune` eşik ayarında, `eval` yalnızca raporlamada kullanılan ayrı cümle ve tohumlardır.
set -eu
set_name=${1:-eval}
dir=${2:-${TMPDIR:-/tmp}/venhall-dsp-eval}
mkdir -p "$dir"
crate=$(dirname "$0")

speak() { # ses dosya metin
  [ -s "$dir/$2.wav" ] || say -v "$1" -o "$dir/$2.wav" --data-format=LEI16@48000 "$3"
}

if [ "$set_name" = tune ]; then
  speak Yelda t1 "Merhaba arkadaşlar. [[slnc 900]] Bugün toplantıda üç konu var. [[slnc 700]] Sesim net geliyor mu? [[slnc 1200]] Tamam, başlıyoruz. [[slnc 600]] Sonuç raporunu cuma günü paylaşacağım."
  speak Daniel t2 "Can you hear me now? [[slnc 800]] Ship the build tonight. [[slnc 1000]] Thanks, that is all for this week."
  SEED=1000 cargo run -q --manifest-path "$crate/Cargo.toml" --release --example evaluate -- "$dir/t1.wav" "$dir/t2.wav"
else
  speak Yelda e1 "Şimdi ekranımı paylaşıyorum. [[slnc 1000]] Sunucu dün gece iki kez yeniden başladı. [[slnc 800]] Fatih, sen de bakabilir misin? [[slnc 1400]] Peki. [[slnc 700]] Hafta sonuna kadar süremiz kaldı, küçük bir test yeterli olur."
  speak Samantha e2 "Sorry, I was on mute. [[slnc 900]] Please check the second page first. [[slnc 1100]] Six sounds good to me, see you then."
  SEED=424242 cargo run -q --manifest-path "$crate/Cargo.toml" --release --example evaluate -- "$dir/e1.wav" "$dir/e2.wav"
fi
