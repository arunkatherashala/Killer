#!/usr/bin/env python3
r"""Python reference for src/inference/pretokenizer.rs and a random corpus generator.

The reference regexes use explicit General_Category classes built from unicodedata (the
third-party `regex` module with \p{L} is not required). Usage from the crate dir:

  python scripts/pretok_reference.py <cases> corpus.txt [seed]
  KILLER_PRETOK_CORPUS=corpus.txt cargo test --lib corpus_matches_python_reference -- --ignored --nocapture

Each line: family <TAB> hex code points <TAB> pre-token lengths in chars.
"""
import re, sys, unicodedata, random
def ranges(pred):
    out=[];s=None
    for cp in range(sys.maxunicode+2):
        ins = cp<=sys.maxunicode and pred(cp)
        if ins and s is None: s=cp
        elif not ins and s is not None: out.append((s,cp-1)); s=None
    return out
def cls(rs): return ''.join(chr(92)+'U%08X-'%a+chr(92)+'U%08X'%b for a,b in rs)
L=cls(ranges(lambda c: unicodedata.category(chr(c)) in ('Lu','Ll','Lt','Lm','Lo')))
N=cls(ranges(lambda c: unicodedata.category(chr(c)) in ('Nd','Nl','No')))
S=r'\t\n\x0b\x0c\r \x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000'
GPT2 = re.compile(rf"'s|'t|'re|'ve|'m|'ll|'d| ?[{L}]+| ?[{N}]+| ?[^{S}{L}{N}]+|[{S}]+(?![^{S}])|[{S}]+")
def l3(nd): return re.compile(rf"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n{L}{N}]?[{L}]+|[{N}]{nd}| ?[^{S}{L}{N}]+[\r\n]*|[{S}]*[\r\n]+|[{S}]+(?![^{S}])|[{S}]+")
LLAMA3=l3('{1,3}'); QWEN2=l3('')
NUM=re.compile(rf"[{N}]")
def split(fam, t):
    if fam=='starcoder':
        out=[];i=0
        for m in NUM.finditer(t):
            if m.start()>i: out+=split('gpt2',t[i:m.start()])
            out.append(m.group()); i=m.end()
        if i<len(t): out+=split('gpt2',t[i:])
        return out
    r={'gpt2':GPT2,'llama3':LLAMA3,'qwen2':QWEN2}[fam]
    out=[];pos=0
    for m in r.finditer(t):
        assert m.start()==pos, (fam,t,m)
        out.append(m.group()); pos=m.end()
    assert pos==len(t)
    return out

if __name__ == '__main__':
    random.seed(int(sys.argv[3]) if len(sys.argv) > 3 else 1)
    pool = list("abcXYZ019 '\t\n\r!?.,;-_()") + ["'s","'T","'re","'VE","'ll","'d","'m"] + \
      [chr(c) for c in [0x93E,0x93F,0x940,0x94D,0x939,0x93F,0x928,0x926,0x940,0x92D,0x93E,0x937,0x93E,
       0x301,0x308,0x24B6,0x24D0,0x2160,0x2161,0x216B,0x2170,0x4F60,0x597D,0x661,0x662,0x6F1,0xBC,0xB2,0x1F600,
       0x17F,0x212A,0x130,0xA0,0x2028,0x3000,0x85,0xE9,0x3B1,0x5D0,0x627,0xE01,0xE31,0xE34,0x1100,0xAC00,0xFF21,0xFF10,
       0x2C6,0x2B0,0x1D400,0x10400,0x1F1E6,0x200D,0xFE0F,0x2167,0x3007,0x16EE,0x10140,0xA8E0,0x1E00,0x1F0,0x2B0]]
    def rnd_char():
        r=random.random()
        if r<0.85: return random.choice(pool)
        while True:
            cp=random.randrange(0x110000)
            if not 0xD800<=cp<=0xDFFF: return chr(cp)
    n=int(sys.argv[1])
    with open(sys.argv[2],'w',encoding='ascii',newline='\n') as f:
        for _ in range(n):
            t=''.join(rnd_char() for _ in range(random.randint(1,30)))
            for fam in ('gpt2','llama3','qwen2','starcoder'):
                p=split(fam,t)
                f.write('%s\t%s\t%s\n'%(fam,' '.join('%X'%ord(c) for c in t),' '.join(str(len(x)) for x in p)))
