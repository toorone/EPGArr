"""A large made-up guide for the container test: big-guide.py <file.xml.gz>."""
import datetime, gzip, random, sys
random.seed(7)
out = sys.argv[1]
CHANNELS = 5000  # 90 programmes each
words = [''.join(random.choice('aeioubcdfglmnprst') for _ in range(random.randint(3, 9))) for _ in range(4000)]
titles = [' '.join(random.choice(words) for _ in range(random.randint(1, 4))).title() for _ in range(80000)]
descs = [' '.join(random.choice(words) for _ in range(random.randint(10, 45))) + '.' for _ in range(5000)]
now = datetime.datetime.now(datetime.timezone.utc).replace(minute=0, second=0, microsecond=0)
f = '%Y%m%d%H%M%S +0000'
times = [(now + datetime.timedelta(hours=h)).strftime(f) for h in range(-4, 92)]
with gzip.open(out, 'wt', compresslevel=1, encoding='utf-8') as w:
    w.write('<?xml version="1.0" encoding="UTF-8"?>\n<tv generator-info-name="big">\n')
    for c in range(CHANNELS):
        ic = f'<icon src="https://example.com/logos/{c}.png"/>' if c % 3 else ''
        w.write(f'<channel id="chan{c}.us"><display-name>Channel {c} HD</display-name>{ic}</channel>\n')
    for c in range(CHANNELS):
        for h in range(90):
            t = random.choice(titles)
            # Every 50th channel gives no stop times.
            stop = '' if c % 50 == 0 else f' stop="{times[h + 1]}"'
            cat = random.choice(('Series', 'Movie', 'News', 'Sports', 'Drama'))
            ep = f'<episode-num system="xmltv_ns">{h % 9}.{h % 20}.</episode-num>' if h % 2 else '<date>1999</date>'
            d = f'<desc lang="en">{random.choice(descs)}</desc>' if h % 3 else ''
            i = f'<icon src="https://example.com/posters/{random.randint(1, 99999)}.jpg"/>' if h % 4 == 0 else ''
            w.write(f'<programme start="{times[h]}"{stop} channel="chan{c}.us"><title lang="en">{t}</title><sub-title>Part {h}</sub-title>{d}<category>{cat}</category>{ep}{i}</programme>\n')
    w.write('</tv>\n')
