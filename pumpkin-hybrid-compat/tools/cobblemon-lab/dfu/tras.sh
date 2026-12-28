cd @LAB@
PUMPKIN_AOT_MIXINS_JAR=$PWD/dfu/mixfix/mod.jar bash heatguard.sh bash dfu/tc-raw.sh --lib -- --ignored weaves_mixins_like_mixin > dfu/tc-mix.out 2>&1
grep -a '^error' -A9 dfu/tc-mix.out | head -50; grep -a 'test result\|panicked\|left:\|right:\|^test ' dfu/tc-mix.out
grep -qa 'test result: ok. 1 passed' dfu/tc-mix.out || exit 1
bash heatguard.sh bash dfu/uno.sh habitat colmena sueltas > dfu/uno.out 2>&1; bash dfu/ver.sh
