"""Summarises bot outputs: python3 dfu/resumen.py SCENARIO..."""
import re, sys
for t in sys.argv[1:]:
    print('=====', t); go = False
    for l in open(f'dfu/bot-{t}.out', errors='replace').read().split('\n'):
        if l.startswith('> !wait 4'): go = True
        if not go: continue
        if l.startswith('CHAT'):
            s = re.sub(r'\\x[0-9a-f]{2}|\\[tn]', ' ', l)
            s = re.sub(r'(hoverEvent|clickEvent|insertion|show_\w+|suggest_command|contents|translate|with|extra|text|action|value|color)\b', '', s)
            print('   ', re.sub(r'\s+', ' ', s)[:300])
        elif l.startswith(('>', 'EFECTO', 'SIN', 'ESTAD', 'MAL', 'CAE', 'apunto', 'expulsado')) and not l.startswith(('> !wait', '> !click')): print(l[:400])
