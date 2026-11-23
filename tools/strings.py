import re, sys
data = open(sys.argv[1], 'rb').read()
out = sys.argv[2]
with open(out + '_ascii.txt', 'w', encoding='utf-8') as f:
    for m in re.finditer(rb'[\x20-\x7e]{6,}', data):
        f.write(f"{m.start():#010x} {m.group().decode('ascii')}\n")
with open(out + '_utf16.txt', 'w', encoding='utf-8') as f:
    for m in re.finditer(rb'(?:[\x20-\x7e]\x00){6,}', data):
        f.write(f"{m.start():#010x} {m.group().decode('utf-16le')}\n")
