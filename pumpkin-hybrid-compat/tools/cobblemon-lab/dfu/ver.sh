# Results of colmena/habitat/sueltas
cd @LAB@
grep -a '^error' -A7 build-compat.log build-host.log | cut -c1-200 | head -60; cut -c1-230 dfu/uno.out
python3 dfu/apariciones.py dfu/bot-habitat.out | cut -c1-900; grep -a 'BLOQUE 16 73' dfu/bot-habitat.out
grep -ah 'BLOQUE com.*\(Habitat\|Pasture\)' dfu/boot-habitat.log dfu/boot-sueltas.log | cut -c1-200 | sort | uniq -c
python3 - <<'P'
import re
for f in ('colmena','sueltas'):
    print('==',f); show=False
    for l in open(f'dfu/bot-{f}.out',errors='replace'):
        if l.startswith('> '): show='data get' in l or 'execute if' in l or 'time set' in l; 
        if l.startswith('> ') and show or re.match('POKEMON|DESAPARECE',l): print(l.rstrip()[:150])
        elif show and l.startswith('CHAT'):
            t=re.sub(r"\\x[0-9a-f]{2}|\\[tn]",' ',l); w=re.findall(r'min_ticks_in_hive|ticks_in_hive|"[\w:]+"|has_glowing_text|conditional\.\w+|\b\d+\b',t); print('   ',' '.join(w)[:260]); show=False
P
