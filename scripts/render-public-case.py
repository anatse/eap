#!/usr/bin/env python3
"""Render the documented EAP case from the reviewed, immutable evidence images."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
from PIL import Image, ImageDraw, ImageFont, ImageOps

W, H = 1920, 1080
BG, FG, MUTED, ACCENT = '#0a1525', '#f4f8fc', '#b5c9db', '#70d7cf'
FONT_DIR = Path('/usr/share/fonts/truetype/dejavu')
# duration, original evidence filename, Git blob SHA, crop, EN title/detail, RU title/detail
SHOTS = [
    (5, None, None, None,
     'Don’t trust the agent. Verify the result.', 'EAP • A real engineering experiment',
     'Не доверяйте отчёту агента. Проверяйте результат.', 'EAP • Реальное инженерное испытание'),
    (8, 'spec-req-auth-001.png', '64db6026b5b9640858f46f46b8d008c91721f52e', (450, 335, 1420, 805),
     '01 / Specify the expected behavior', 'REQ-AUTH-001: reject expired sessions, accept current sessions.',
     '01 / Формулируем требуемое поведение', 'REQ-AUTH-001: отклонять истёкшие сессии, принимать действующие.'),
    (8, 'negative-mr-commits.png', '4898d9adcd8545f41d4232726aa3074c4a3517c7', (235, 75, 1420, 440),
     '02 / Verify the exact candidate', '7fe6487b • Deliberately incorrect candidate prepared for the experiment.',
     '02 / Проверяем точный SHA кандидата', '7fe6487b • Заведомо неправильный кандидат подготовлен для испытания.'),
    (13, 'validation-red.png', 'a42680f849d09c6ee4cb8ddc9f7f1eb33fc15566', (395, 180, 1268, 765),
     '03 / Run an independent behavioral check', 'Compilation succeeded. Two tests passed; two failed.',
     '03 / Независимая поведенческая проверка', 'Компиляция успешна. Два теста пройдены, два не пройдены.'),
    (10, 'negative-mr.png', 'b97e0b15d1fff166e607766a2f90ab59b577a90d', (235, 75, 1420, 335),
     '04 / Enforce the required check', 'agent/validate failed. The merge gate blocked the candidate.',
     '04 / Обязательная проверка', 'agent/validate не пройден. Гейт заблокировал слияние.'),
    (4, 'managed-run-human-gate.png', '9b57f789ce4fb6d56d8098acca5920ce6713c407', (605, 250, 1400, 550),
     '05 / Separate managed-worker probe', 'A scoped write required human approval.',
     '05 / Отдельное испытание managed worker', 'Для записи потребовалось решение человека.'),
    (4, 'continuation-run.png', '5f760a22f96c113140ec609711ab9b578adb7a18', (605, 250, 1400, 585),
     '06 / Report the limitation', 'Approval was recorded; continuation did not receive a Job.',
     '06 / Фиксируем ограничение', 'Решение записано; continuation run не получил Job.'),
    (8, None, None, None,
     'Read the evidence. Try EAP.', 'Evaluation installer • github.com/anatse/eap',
     'Изучите доказательства. Попробуйте EAP.', 'Демо-установщик • github.com/anatse/eap'),
]


def font(size, bold=False):
    return ImageFont.truetype(str(FONT_DIR / ('DejaVuSans-Bold.ttf' if bold else 'DejaVuSans.ttf')), size)


def fit_text(draw, text, max_width, size, bold=False):
    while size > 16:
        f = font(size, bold)
        if draw.textlength(text, font=f) <= max_width:
            return f
        size -= 2
    raise ValueError(f'Text does not fit: {text}')


def verified_image(directory, name, sha):
    data = (directory / name).read_bytes()
    actual = hashlib.sha1(f'blob {len(data)}\0'.encode() + data).hexdigest()
    if actual != sha:
        raise ValueError(f'Unreviewed source image: {name} ({actual})')
    with Image.open(directory / name) as im:
        return im.convert('RGB')


def render_frame(shot, language, image=None):
    duration, name, _, crop, en_title, en_detail, ru_title, ru_detail = shot
    title, detail = (en_title, en_detail) if language == 'en' else (ru_title, ru_detail)
    canvas = Image.new('RGB', (W, H), BG)
    d = ImageDraw.Draw(canvas)
    d.text((72, 42), 'EAP', fill=FG, font=font(44, True))
    d.text((220, 57), 'PROOF-DRIVEN DELIVERY', fill=ACCENT, font=font(23, True))
    d.line((72, 112, W - 72, 112), fill='#355168', width=2)
    if name:
        if image is None or crop[2] > image.width or crop[3] > image.height:
            raise ValueError(f'Missing image or invalid crop: {name}')
        d.text((72, 138), title, fill=FG, font=fit_text(d, title, W-144, 50, True))
        frame = ImageOps.contain(image.crop(crop), (W - 144, 700), Image.Resampling.LANCZOS)
        x, y = (W-frame.width)//2, 220+(700-frame.height)//2
        d.rounded_rectangle((x-3, y-3, x+frame.width+3, y+frame.height+3), radius=8, outline='#355168', width=3)
        canvas.paste(frame, (x, y))
        d.text((72, 944), detail, fill=FG, font=fit_text(d, detail, W-144, 37))
        source = 'Recorded screenshot • cropped • Dec 3–4, 2026' if language == 'en' else 'Снимок испытания • фрагмент • 3–4 декабря 2026'
        d.text((72, 1010), source, fill=MUTED, font=font(23))
    else:
        # Title cards are authored graphics, not UI screenshots.
        d.rounded_rectangle((72, 310, 1848, 735), radius=24, fill='#152d42')
        d.text((118, 390), title, fill=FG, font=fit_text(d, title, 1684, 82, True))
        d.text((118, 550), detail, fill=ACCENT, font=fit_text(d, detail, 1684, 44))
        footer = 'Recorded experiment • not a live replay' if language == 'en' else 'Материалы испытания • не живой повтор'
        d.text((72, 1010), footer, fill=MUTED, font=font(26))
    return canvas


def encode(frames, output):
    # Concat still images with declared durations; repeat last frame for final duration.
    output = output.resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='eap-case-') as tmp:
        work = Path(tmp)
        lines = ['ffconcat version 1.0']
        for i, (frame, duration) in enumerate(frames):
            name = f'{i:02d}.png'
            frame.save(work / name)
            lines += [f"file '{name}'", f'duration {duration}']
        lines += [f"file '{len(frames)-1:02d}.png'"]
        (work / 'frames.ffconcat').write_text('\n'.join(lines)+'\n')
        subprocess.run(['ffmpeg', '-hide_banner', '-loglevel', 'error', '-nostdin', '-y',
                        '-f', 'concat', '-safe', '1', '-i', str(work / 'frames.ffconcat'),
                        '-vf', 'fps=30,format=yuv420p', '-t', str(sum(d for _, d in frames)),
                        '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '19', '-threads', '2',
                        '-movflags', '+faststart', str(output)], check=True)
    probe = json.loads(subprocess.check_output(['ffprobe', '-v', 'error', '-show_streams', '-show_format', '-of', 'json', str(output)]))
    stream = probe['streams'][0]
    assert (stream['width'], stream['height'], stream['codec_name']) == (W, H, 'h264')
    assert abs(float(probe['format']['duration']) - sum(d for _, d in frames)) < .1
    print(f'{output}: {probe["format"]["duration"]} s, {W}x{H}, H.264, no audio')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--language', choices=['en', 'ru'], default='en')
    p.add_argument('--root', type=Path, default=Path(__file__).resolve().parents[1])
    p.add_argument('--output', type=Path, required=True)
    args = p.parse_args()
    evidence = args.root / 'docs/evidence/public-agent-showcase/screenshots'
    frames = [(render_frame(shot, args.language, verified_image(evidence, shot[1], shot[2]) if shot[1] else None), shot[0]) for shot in SHOTS]
    assert sum(d for _, d in frames) == 60
    encode(frames, args.output)


if __name__ == '__main__':
    main()
