cd @LAB@; export PERFIL=1 VIAJES=5 T=460 PROTO=777; rm -f dfu/muestreo-*.txt
MCA=1 bash heatguard.sh bash dfu/sin-mods.sh oficial; HOST=$PWD/target-host/perf/host-normal bash heatguard.sh bash dfu/sin-mods.sh nuestro
wc -l dfu/muestreo-*.txt; python3 dfu/comparar.py dfu/muestreo-oficial.txt dfu/muestreo-nuestro.txt
