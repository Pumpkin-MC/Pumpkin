"""The species each /checkspawn of a scenario lists, and what changes from one to the next."""
import re, sys
last, command = None, ""
for line in open(sys.argv[1], errors="replace"):
    if line.startswith("> /"): command = line.strip()[:90]
    if line.startswith("CHAT") and "checkspawn" in command and ("cobblemon.species" in line or "herd" in line):
        found = set(re.findall(r"cobblemon\.species\.(\w+)\.name|\\x0?\w?(\w+-herd-\d+)", line)); found = {a or b for a, b in found}
        print(command, len(found)); 
        if last is not None: print("   +", sorted(found - last), "\n   -", sorted(last - found))
        last = found
