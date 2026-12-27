#!/bin/sh
# 壊れた子のプロセスの代わり（script_process.rs）。宣言していない権限のホスト関数を呼び、答えを待ち続ける。
printf '\027\000\000\000{"Call":{"Secret":"x"}}'
exec sleep 10
