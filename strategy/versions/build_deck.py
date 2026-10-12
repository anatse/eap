from pathlib import Path
from html import escape
import re

ROOT = Path(__file__).resolve().parent
FIGURES = ROOT / 'figures'
FIGURES.mkdir(exist_ok=True)
INK, MUTED, BLUE, TEAL, PURPLE, RED = '#172b36', '#475b65', '#235b88', '#00675c', '#64418a', '#a33d36'
PAPER, LINE, WASH = '#f8faf9', '#b7c8ce', '#e8f3ef'

def text(x, y, value, size=26, color=INK, weight=400, anchor='start'):
    lines = value.split('\n')
    spans = ''.join(f'<tspan x="{x}" dy="{0 if i == 0 else size * 1.22}">{escape(line)}</tspan>' for i, line in enumerate(lines))
    return f'<text x="{x}" y="{y}" font-size="{size}" fill="{color}" font-weight="{weight}" text-anchor="{anchor}">{spans}</text>'

def rect(x,y,w,h,fill='white',stroke=LINE,r=16,dash=False,sw=2):
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"'+(' stroke-dasharray="8 7"' if dash else '')+'/>'

def path(d,color=TEAL,width=3,arrow=True,dash=False):
    return f'<path d="{d}" fill="none" stroke="{color}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"'+(f' marker-end="url(#{"red-arrow" if color==RED else "blue-arrow" if color==BLUE else "purple-arrow" if color==PURPLE else "arrow"})"' if arrow else '')+(' stroke-dasharray="8 7"' if dash else '')+'/>'

def icon(kind,x,y,scale=1,color=TEAL):
    return f'<g transform="translate({x},{y}) scale({scale})" style="color:{color}"><use href="#{kind}"/></g>'

def label_node(kind,x,y,label,size=27,scale=1.2,color=TEAL,sub=None):
    s=icon(kind,x,y,scale,color)+text(x+32*scale,y+78*scale,label,size,color,600,'middle')
    if sub: s+=text(x+32*scale,y+78*scale+size*1.3,sub,22,MUTED,400,'middle')
    return s

def capsule(x,y,w,label,color=TEAL):
    return rect(x,y,w,42,WASH,color,21,False,1.5)+text(x+w/2,y+28,label,21,color,600,'middle')

def pair(x,y,scale=1,caption=True):
    s=icon('human',x,y,scale,BLUE)+icon('harness',x+78*scale,y,scale,BLUE)
    s+=path(f'M {x+58*scale} {y+34*scale} H {x+76*scale}',BLUE,2,False)
    if caption: s+=text(x+72*scale,y+83*scale,'Инженер + harness',22,BLUE,500,'middle')
    return s

def platform(x,y,w=620,h=160,full=False):
    s=rect(x,y,w,h,TEAL,TEAL,18)
    s+=icon('platform',x+18,y+22,1.1,'white')
    s+=text(x+100,y+43,'Платформа агентной инженерии',30,'white',600)
    s+=text(x+100,y+73,'Agentic Engineering Platform · AEG',24,'white')
    s+=text(x+w/2,y+116,'Правила   ·   Процессы   ·   Контекст',26,'white',500,'middle')
    if full: s+=text(x+w/2,y+148,'Полномочия · Задачи · Проверки · История',23,'white',400,'middle')
    return s

def footer(left,right='Человек задаёт цели, согласует требования и принимает результат'):
    return path('M 48 1012 H 1872',LINE,1,False)+text(48,1046,left,21,MUTED)+text(1872,1046,right,21,MUTED,400,'end')

def head(chapter,title,subtitle=''):
    s=text(48,42,chapter.upper(),21,TEAL,700)+text(48,101,title,48,INK,600)
    if subtitle: s+=text(48,141,subtitle,27,MUTED)
    return s

DEFS='''<defs>
<marker id="arrow" markerWidth="9" markerHeight="9" refX="8" refY="4.5" orient="auto"><path d="M 0 0 L 9 4.5 L 0 9 Z" fill="#00675c"/></marker>
<marker id="blue-arrow" markerWidth="9" markerHeight="9" refX="8" refY="4.5" orient="auto"><path d="M 0 0 L 9 4.5 L 0 9 Z" fill="#235b88"/></marker>
<marker id="purple-arrow" markerWidth="9" markerHeight="9" refX="8" refY="4.5" orient="auto"><path d="M 0 0 L 9 4.5 L 0 9 Z" fill="#64418a"/></marker>
<marker id="red-arrow" markerWidth="9" markerHeight="9" refX="8" refY="4.5" orient="auto"><path d="M 0 0 L 9 4.5 L 0 9 Z" fill="#a33d36"/></marker>
<symbol id="human" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><circle cx="32" cy="14" r="10" fill="#edf3f7"/><path d="M 12 57 V 47 C 12 27 52 27 52 47 V 57 Z" fill="#edf3f7"/><path d="M 23 42 V 57 M 41 42 V 57"/></g></symbol>
<symbol id="agent" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 32 13 V 5"/><circle cx="32" cy="4" r="3" fill="currentColor"/><rect x="10" y="14" width="44" height="35" rx="10" fill="#e8f3ef"/><path d="M 5 25 V 39 M 59 25 V 39 M 21 56 H 43"/><circle cx="23" cy="29" r="3" fill="currentColor"/><circle cx="41" cy="29" r="3" fill="currentColor"/><path d="M 23 40 H 41"/></g></symbol>
<symbol id="harness" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><rect x="3" y="5" width="58" height="43" rx="5" fill="#edf3f7"/><path d="M 3 15 H 61 M 21 57 H 43 M 32 48 V 57 M 12 23 L 19 29 L 12 35 M 25 35 H 34"/><rect x="40" y="22" width="13" height="14" rx="4" fill="#e8f3ef"/><path d="M 46 18 V 22 M 43 28 H 44 M 49 28 H 50"/></g></symbol>
<symbol id="platform" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 3 22 L 32 6 L 61 22 L 32 39 Z M 3 34 L 32 51 L 61 34 M 3 46 L 32 63 L 61 46"/></g></symbol>
<symbol id="document" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 12 4 H 40 L 53 17 V 60 H 12 Z" fill="#fff"/><path d="M 40 4 V 17 H 53 M 21 28 H 44 M 21 38 H 44 M 21 48 H 36"/></g></symbol>
<symbol id="search" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><circle cx="27" cy="26" r="19" fill="#fff"/><path d="M 41 40 L 59 58 M 17 25 H 36 M 22 17 H 33 M 21 33 H 33"/></g></symbol>
<symbol id="check" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><circle cx="32" cy="32" r="27" fill="#e8f3ef"/><path d="M 17 32 L 27 42 L 47 20" stroke-width="5"/></g></symbol>
<symbol id="git" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><circle cx="18" cy="11" r="7"/><circle cx="18" cy="52" r="7"/><circle cx="48" cy="19" r="7"/><path d="M 18 18 V 45 M 48 26 C 48 45 18 29 18 45"/></g></symbol>
<symbol id="tasks" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><rect x="7" y="8" width="50" height="48" rx="6" fill="#fff"/><path d="M 17 20 L 21 24 L 27 17 M 33 21 H 48 M 17 34 L 21 38 L 27 31 M 33 35 H 48 M 17 48 H 25 M 33 49 H 48"/></g></symbol>
<symbol id="books" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><rect x="4" y="9" width="15" height="48" rx="3" fill="#fff"/><rect x="23" y="4" width="15" height="53" rx="3" fill="#fff"/><path d="M 45 10 L 56 7 L 64 52 L 53 55 Z" fill="#fff"/><path d="M 8 18 H 15 M 27 15 H 34 M 8 48 H 15 M 27 48 H 34"/></g></symbol>
<symbol id="tools" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 36 9 C 51 1 62 11 55 27 L 43 22 L 35 30 L 40 42 C 29 47 24 32 9 57 L 3 51 L 31 23 Z" fill="#fff"/></g></symbol>
<symbol id="server" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><rect x="7" y="5" width="50" height="22" rx="5" fill="#fff"/><rect x="7" y="35" width="50" height="22" rx="5" fill="#fff"/><circle cx="17" cy="16" r="2" fill="currentColor"/><circle cx="17" cy="46" r="2" fill="currentColor"/><path d="M 31 16 H 48 M 31 46 H 48"/></g></symbol>
<symbol id="eye" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 3 32 Q 32 0 61 32 Q 32 64 3 32 Z" fill="#fff"/><circle cx="32" cy="32" r="10"/></g></symbol>
<symbol id="chart" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 7 5 V 56 H 59 M 15 42 L 28 28 L 39 37 L 56 12"/><circle cx="28" cy="28" r="3" fill="currentColor"/><circle cx="39" cy="37" r="3" fill="currentColor"/></g></symbol>
<symbol id="shield" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 32 3 L 56 12 V 30 Q 56 48 32 61 Q 8 48 8 30 V 12 Z" fill="#fff"/><path d="M 20 30 L 29 39 L 45 22"/></g></symbol>
<symbol id="clock" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><circle cx="32" cy="32" r="26" fill="#fff"/><path d="M 32 15 V 33 L 44 41"/></g></symbol>
<symbol id="archive" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="3"><path d="M 7 21 H 57 V 58 H 7 Z M 3 7 H 61 V 21 H 3 Z" fill="#fff"/><path d="M 23 32 H 41 M 28 40 L 33 45 L 44 34"/></g></symbol>
</defs>'''

def overview():
    s=head('Карта развития','Инженерная работа с AI: четыре разных способа организации','Личные инструменты → общая платформа и самостоятельные агенты → координация → новые горизонты')
    s+=rect(388,185,790,750,WASH,TEAL,22,False,3)
    s+=capsule(422,165,550,'БЛИЖАЙШИЙ ФОКУС · ПЛАТФОРМА УЖЕ СОЗДАНА')
    for x,num,name,status in [(48,'1','Инженер + агент','СЕЙЧАС · ЗАВЕРШАЕМ'),(422,'2','Инженеры + самостоятельные агенты','ОСВАИВАЕМ В ОБЩЕЙ ПЛАТФОРМЕ'),(1216,'3','Команда агентов','ПОСЛЕ УСТОЙЧИВОГО ЭТАПА 2'),(1588,'4','Сквозная инженерия','ГОРИЗОНТ ГИПОТЕЗ')]:
        s+=text(x,238,num,34,TEAL,700)+text(x+43,236,name,24 if num=='4' else 28,INK,600)+text(x,270,status,18,TEAL if num=='2' else MUTED,600)
    s+=icon('human',72,350,1.3,BLUE)+icon('harness',236,350,1.3,BLUE)
    s+=path('M 166 390 H 227',BLUE,4)
    s+=text(120,465,'Инженер',25,BLUE,600,'middle')+text(277,465,'Harness',25,BLUE,600,'middle')
    s+=text(198,505,'Агент в рабочей среде',24,MUTED,400,'middle')
    s+=path('M 319 395 H 340 V 586 H 222',BLUE,3)+icon('git',140,541,1.35,BLUE)
    s+=text(194,673,'Результат ведёт\nи проверяет человек',27,INK,500,'middle')
    s+=icon('books',68,760,1,BLUE)+icon('tools',174,760,1,BLUE)+icon('check',278,760,1,BLUE)
    s+=text(48,866,'Методики · скилы · обучение',22,BLUE,600)
    s+=text(48,955,'Выход: опыт переносится\nмежду инженерами',23,MUTED)
    s+=text(783,300,'Многие инженеры продолжают работать со своими harness',23,BLUE,500,'middle')
    for x in (459,660,861): s+=pair(x,316,.96,False)
    for x in (529,730,931): s+=path(f'M {x} 378 V 420',BLUE,2)
    s+=platform(440,430,684,151,True)
    s+=path('M 785 581 V 624',TEAL,3)
    for x in (555,749,942): s+=icon('agent',x,628,1.05,TEAL)
    s+=text(783,738,'Самостоятельные агенты исполняют согласованные задачи',23,TEAL,600,'middle')
    s+=text(460,784,'Цикл развития самой среды',23,INK,600)
    xs=[466,594,730,878,1020]
    labels=['Задача','Запуск','Наблюдение','Анализ','Изменение']
    kinds=['tasks','agent','eye','search','tools']
    for x,lab,kind in zip(xs,labels,kinds):
        s+=icon(kind,x+17,799,.6,TEAL)+text(x+36,867,lab,19,INK,500,'middle')
    for x1,x2 in zip(xs,xs[1:]): s+=path(f'M {x1+71} 822 H {x2+5}',TEAL,2)
    s+=path('M 1060 880 V 900 H 630 V 880',TEAL,2)+text(842,924,'Повторяем, сравниваем, сохраняем опыт',20,TEAL,500,'middle')
    s+=text(422,976,'Выход: самостоятельность доказана на серии задач',23,TEAL,600)
    s+=path('M 352 553 H 405',TEAL,4)+path('M 1176 553 H 1212',TEAL,4)+path('M 1544 553 H 1584',TEAL,3,True,True)
    s+=pair(1260,313,.83,False)+text(1385,398,'Инженеры остаются',23,BLUE,500,'middle')
    s+=rect(1245,428,280,58,WASH,TEAL,9)+text(1385,465,'Общая платформа',25,TEAL,600,'middle')
    for x,y in [(1270,549),(1432,549),(1350,696)]: s+=icon('agent',x,y,.95,TEAL)
    s+=path('M 1299 615 L 1377 686',TEAL,3)+path('M 1462 615 L 1384 686',TEAL,3)+path('M 1350 581 H 1424',TEAL,3)
    s+=text(1302,533,'Автор',21,TEAL,500,'middle')+text(1462,533,'Проверяющий',21,TEAL,500,'middle')
    s+=text(1381,796,'Общий результат',24,TEAL,600,'middle')
    s+=text(1246,866,'Роли · передача контекста\nЗависимости · координация',23,MUTED)
    s+=text(1216,955,'Выход: координация\nдаёт измеримый выигрыш',23,MUTED)
    for x in (1610,1745): s+=pair(x,289,.45,False)
    for x,y,kind in [(1620,341,'git'),(1780,341,'git'),(1700,449,'git')]: s+=icon(kind,x,y,.9,TEAL)
    s+=path('M 1650 407 L 1727 452',TEAL,2,False)+path('M 1810 407 L 1735 452',TEAL,2,False)
    s+=text(1730,561,'Несколько систем',24,INK,600,'middle')
    s+=icon('server',1660,600,1.1,TEAL)+icon('eye',1780,600,1.1,TEAL)
    s+=path('M 1738 635 H 1770',TEAL,2,True,True)
    s+=text(1745,722,'Доставка и\nобратная связь\nэксплуатации',25,INK,500,'middle')
    s+=text(1590,866,'Границы расширяются\nпо результатам пилотов',23,MUTED)
    s+=text(1590,955,'Каждый следующий\nшаг — гипотеза',23,MUTED)
    return s+footer('Этап 2: инженеры с AI и самостоятельные агенты работают в одной организационной среде','')

def practice():
    s=head('1 / Завершить текущий этап правильно','Личная практика должна стать воспроизводимым навыком команды','Инженер ставит работу, управляет контекстом и проверяет результат')
    s+=rect(48,204,620,595,'#edf3f7',BLUE,20)
    s+=text(358,256,'Рабочее место инженера',31,BLUE,600,'middle')
    s+=icon('human',283,293,2.1,BLUE)+icon('harness',435,290,2.1,BLUE)
    s+=path('M 419 356 H 443',BLUE,3)
    s+=text(350,463,'Harness: агент, инструменты и правила',26,BLUE,500,'middle')
    for x,kind,lab in [(116,'document','Требования'),(300,'books','Контекст'),(484,'tools','Скилы')]:
        s+=label_node(kind,x,530,lab,23,.9,BLUE)
    s+=path('M 354 488 V 522',BLUE,3)
    s+=icon('git',158,660,1,BLUE)+icon('check',474,660,1,TEAL)+path('M 228 692 H 458',TEAL,3)
    s+=text(206,763,'Изменение',23,BLUE,500,'middle')+text(506,763,'Проверка',23,TEAL,500,'middle')
    s+=path('M 680 502 H 782',TEAL,4)+text(735,467,'Разбор',23,TEAL,600,'middle')
    s+=rect(796,204,1076,595,'white',LINE,20)+text(834,256,'Что сохраняем и передаём',31,INK,600)
    for x,y,kind,title,desc in [(841,309,'document','Методика SDD','Намерение → spec → задачи → проверка'),(841,466,'tools','Проверенные скилы','Для конкретных моделей и классов задач'),(841,624,'search','Разобранные ошибки','Причина → корректировка → новый запуск')]:
        s+=icon(kind,x,y,1.2,TEAL)+text(x+110,y+29,title,30,INK,600)+text(x+110,y+78,desc,26,MUTED)
    s+=path('M 1170 805 V 828 H 1230 V 846',TEAL,3)
    for x in (950,1200,1450): s+=pair(x,856,.9,False)
    s+=text(48,904,'Другой инженер проходит change\nи независимо проверяет результат',29,TEAL,600)
    s+=text(1332,973,'Практика → разбор → повтор → обучение',26,BLUE,500,'middle')
    return s+footer('SDD — разработка по согласованной спецификации','Обучение продолжается на следующих этапах')

def shared():
    s=head('2 / Общая организационная среда','Платформа объединяет инженеров и самостоятельных агентов','Два способа исполнения используют общие требования, знания, правила и проверки')
    s+=rect(48,205,880,235,'#edf3f7',BLUE,18)+text(82,252,'Инженеры со своими harness',31,BLUE,600)
    for x in (134,400,666): s+=pair(x,295,1,False)
    s+=text(82,415,'Человек ведёт сессию и управляет исполнением',26,BLUE)
    s+=rect(992,205,880,235,WASH,TEAL,18)+text(1028,252,'Самостоятельные агенты',31,TEAL,600)
    for x in (1125,1370,1615): s+=icon('agent',x,288,1.2,TEAL)
    s+=text(1028,415,'Запускаются по задаче и работают в заданных границах',26,TEAL)
    s+=path('M 488 440 V 483',BLUE,4)+path('M 1432 440 V 483',TEAL,4)
    s+=rect(48,491,1824,350,'white',TEAL,22,False,3)
    s+=platform(78,514,1764,124)
    columns=[(134,'shield','Правила и полномочия','Что разрешено\nКогда нужно решение человека'),(566,'tasks','Процессы','Постановка · исполнение\nПроверка · приёмка'),(1000,'books','Контекст','Код · требования · решения\nНужные версии знаний'),(1438,'eye','Наблюдение','Журналы · проверки\nИстория и результаты')]
    for x,kind,title,desc in columns:
        s+=icon(kind,x,669,.95,TEAL)+text(x+89,697,title,26,INK,600)+text(x+89,744,desc,23,MUTED)
    s+=path('M 960 842 V 891',TEAL,4)+icon('check',770,895,1,TEAL)
    s+=text(871,923,'Проверенный результат change',33,TEAL,600)+text(871,962,'Точная версия · свидетельства проверок · решение человека',25,MUTED)
    return s+footer('Инженеры, harness и локальная работа сохраняются','AEG — платформа агентной инженерии')

def lifecycle():
    s=head('2 / Полный жизненный цикл change','Один change связывает намерение, исполнение и приёмку','Change — существующее изменение OpenSpec; предварительный анализ и тестирование входят в полный путь')
    xs=[154,520,886,1252,1618]
    top=[('document','Намерение','Цель и ожидаемый эффект'),('search','Предварительный анализ','Источники · влияние · вопросы'),('document','Постановка change','Proposal · design · spec · tasks'),('human','Согласование','Человек принимает требования'),('agent','Исполнение задач','Контекст · инструменты · границы')]
    for x,(kind,lab,sub) in zip(xs,top): s+=label_node(kind,x,246,lab,27,1.25,BLUE if kind=='human' else TEAL,sub)
    for x in xs[:-1]: s+=path(f'M {x+106} 291 H {x+335}',TEAL,4)
    s+=path('M 1660 430 V 520',TEAL,4)
    bottom=[('archive','Знания сохранены','Sync / archive'),('human','Ревью и приёмка','Независимая проверка · человек'),('server','Проверка на Dev','Фактическая версия стенда'),('check','Сборка и тесты','Сценарии на точной версии'),('git','Код и merge request','Связь с задачей и запуском')]
    for x,(kind,lab,sub) in zip(xs,bottom): s+=label_node(kind,x,558,lab,27,1.25,BLUE if kind=='human' else TEAL,sub)
    for x in xs[1:]: s+=path(f'M {x-24} 603 H {x-255}',TEAL,4)
    s+=path('M 1292 729 V 808 H 1658 V 717',RED,3,True,True)
    s+=text(1463,850,'Ошибка проверки → исправление',25,RED,600,'middle')
    s+=path('M 1292 236 V 187 H 929 V 236',BLUE,3,True,True)
    s+=text(1110,177,'Новые требования → новое согласование',23,BLUE,500,'middle')
    s+=rect(48,889,1824,80,WASH,TEAL,14)+text(960,939,'След выполнения: намерение → требования → задачи → запуски → код → проверки → приёмка',28,TEAL,500,'middle')
    return s+footer('Статус «завершено» подтверждается проверками результата','Начальный пилот: один репозиторий и Dev')

def evolution():
    s=head('2 / Цикл развития самостоятельности','Каждый запуск улучшает условия следующего','Наблюдаем ход работы и результат; проверяем причину сбоя и перенос улучшения на новые задачи')
    s+=icon('tasks',48,193,.9,TEAL)+text(135,222,'Задача',27,TEAL,600)
    s+=text(135,260,'Критерии · границы\nБюджет',21,MUTED)
    s+=path('M 142 304 H 397',TEAL,3)
    positions=[(450,220,'agent','Запуск'),(802,457,'eye','Наблюдение'),(450,729,'search','Анализ'),(92,457,'tools','Изменение')]
    for x,y,kind,lab in positions:
        s+=rect(x-42,y-32,192,173,'white',TEAL,20)
        s+=label_node(kind,x,y,lab,27,1.3,TEAL)
    s+=path('M 588 299 C 778 299 857 369 857 417',TEAL,4)
    s+=path('M 857 635 C 857 740 759 787 600 787',TEAL,4)
    s+=path('M 408 787 C 244 787 146 735 146 633',TEAL,4)
    s+=path('M 146 417 C 146 335 262 297 400 297',TEAL,4)
    s+=text(690,389,'Действия и инструменты\nПроверки · вмешательства',23,MUTED,400,'middle')
    s+=text(735,669,'Результат\nПричина и потери',21,MUTED,400,'middle')
    s+=text(300,674,'Гипотеза изменения\nОжидаемый эффект',21,MUTED,400,'middle')
    s+=text(275,390,'Новый запуск\nСопоставимые условия',23,MUTED,400,'middle')
    s+=icon('books',412,461,1.55,TEAL)+text(460,614,'Опыт становится\nзнанием команды',26,TEAL,600,'middle')
    s+=path('M 944 519 H 1042',TEAL,3)+text(1058,239,'Что можем улучшать',34,INK,600)
    data=[('platform','Платформа','Инструменты и ограничения'),('tasks','Процесс','Постановка и маршрут работы'),('books','Контекст','Источники, версии и состав'),('harness','Harness и скилы','Метод исполнения задачи'),('agent','Модель и профиль','Способность, цена и настройки'),('human','Обучение инженеров','Постановка, наблюдение, приёмка')]
    for i,(kind,lab,sub) in enumerate(data):
        y=285+i*108
        s+=icon(kind,1064,y,.9,BLUE if kind in ('human','harness') else TEAL)+text(1151,y+29,lab,29,INK,600)+text(1151,y+65,sub,24,MUTED)
    s+=text(48,964,'Успех на разобранной задаче → проверка на новых задачах → сохранение применимости метода',28,TEAL,500)
    return s+footer('По возможности проверяем одно существенное изменение за итерацию','Изменения требований согласует человек')

def autonomy():
    s=head('2 / Как понять, что процесс готов к расширению','Самостоятельность измеряется между решениями человека','Обязательное согласование, независимая приёмка и ручное спасение — разные события')
    s+=text(48,215,'ОБЯЗАТЕЛЬНЫЕ РЕШЕНИЯ ЧЕЛОВЕКА',23,BLUE,600)
    for x,lab in [(260,'Принять требования'),(960,'Разрешить значимый риск'),(1660,'Принять результат')]:
        s+=icon('human',x-38,238,1.2,BLUE)+text(x,351,lab,27,BLUE,600,'middle')
        s+=path(f'M {x} 367 V 425',BLUE,3)
    s+=rect(48,432,1824,151,WASH,TEAL,18)
    items=[(150,'document','Принятая spec'),(536,'agent','Исполнение'),(960,'check','Проверки'),(1370,'git','Результат'),(1710,'check','Приёмка')]
    for x,kind,lab in items: s+=icon(kind,x,451,.85,TEAL)+text(x+31,554,lab,25,TEAL,600,'middle')
    for x1,x2 in zip([220,606,1030,1440],[516,938,1350,1690]): s+=path(f'M {x1} 480 H {x2}',TEAL,3)
    s+=text(48,641,'РУЧНЫЕ СПАСЕНИЯ',23,RED,600)+text(48,751,'Фиксируем причину и затраты вмешательства',23,MUTED)
    for x,lab,target in [(410,'Неясная постановка',565),(905,'Потерян контекст',990),(1410,'Проверка не пройдена',1403)]:
        s+=icon('human',x,669,.8,RED)+text(x+90,695,lab,25,RED,500)
        s+=path(f'M {x+27} 660 V 612 H {target} V 585',RED,2.5,True,True)
    for x,kind,lab,sub in [(72,'shield','Качество','Выполнены сценарии'),(530,'agent','Вмешательства','Меньше ручных спасений'),(986,'clock','Время и стоимость','Все попытки и работа человека'),(1444,'books','Переносимость','Новые задачи и инженеры')]:
        s+=icon(kind,x,806,.9,TEAL)+text(x+83,834,lab,28,INK,600)+text(x+83,877,sub,22,MUTED)
    s+=text(960,967,'Сначала измеряем исходный уровень; затем согласуем границы и проверяем серию запусков',28,TEAL,500,'middle')
    return s+footer('Время ожидания и неизвестные расходы отражаются явно','Решение о переходе опирается на серию результатов')

def cooperation():
    s=head('3 / После устойчивого самостоятельного исполнения','Мультиагентность добавляет координацию работы','Пример распределения ролей: один change, общий контекст, зависимости и независимая проверка')
    for x in (1290,1484,1678): s+=pair(x,178,.8,False)
    s+=text(1490,283,'Инженеры и harness продолжают работать',24,BLUE,500,'middle')
    s+=path('M 1805 219 H 1855 V 840',BLUE,2)
    s+=label_node('document',70,460,'Согласованный\nchange',25,1.35,TEAL)
    s+=path('M 215 505 H 372',TEAL,4)
    s+=label_node('agent',395,460,'Планирование',29,1.35,TEAL)
    s+=text(439,662,'Задачи и зависимости',24,MUTED,400,'middle')
    for x,y,lab in [(740,300,'Архитектура'),(740,560,'Реализация'),(1100,560,'Тестирование')]:
        s+=rect(x-36,y-27,218,188,'white',TEAL,18)+label_node('agent',x+35,y,lab,26,1.2,TEAL)
    s+=path('M 493 499 H 650 V 345 H 699',TEAL,3)
    s+=path('M 493 505 H 650 V 607 H 698',TEAL,3)
    s+=path('M 811 465 V 527',TEAL,3)+path('M 923 608 H 1058',TEAL,3)
    s+=rect(1450,393,370,312,WASH,TEAL,20)
    s+=label_node('agent',1580,426,'Независимое ревью',28,1.35,TEAL)
    s+=icon('check',1511,593,.7,TEAL)+text(1578,626,'Общий результат',26,TEAL,600)
    s+=path('M 923 345 H 1335 V 481 H 1440',TEAL,3)
    s+=path('M 1288 608 H 1440',TEAL,3)
    s+=path('M 1580 713 V 761 H 811 V 732',RED,3,True,True)+text(1210,796,'Замечания возвращаются ответственному автору',23,RED,500,'middle')
    s+=rect(48,856,1824,91,TEAL,TEAL,15)
    s+=text(960,894,'Общая платформа: контекст · правила · задачи · передача работы · история · проверки',28,'white',500,'middle')
    s+=text(960,932,'Сравниваем качество, время и стоимость с исходным режимом — учитывая цену координации',23,'white',400,'middle')
    return s+footer('Состав ролей определяется проверяемой задачей','Архитектура координации — отдельное решение')

def horizon():
    s=head('4 / Область исследовательских гипотез','Расширяем границы проверенного инженерного цикла','Каждое направление требует отдельного пилота, доказательства качества и оценки риска')
    s+=platform(612,470,695,168,True)
    s+=text(958,265,'Инженеры и самостоятельные агенты',26,BLUE,500,'middle')
    for x in (716,936,1156): s+=pair(x,297,.78,False)+path(f'M {x+53} 363 V 454',BLUE,2)
    for x in (769,949,1129): s+=icon('agent',x,679,.9,TEAL)
    s+=text(958,782,'Устойчиво выполняемый change',30,TEAL,600,'middle')
    s+=rect(48,211,491,479,'white',LINE,20,True)
    s+=text(82,260,'Несколько репозиториев и систем',27,INK,600)
    for x,y in [(114,319),(356,319),(232,457)]: s+=icon('git',x,y,1.25,TEAL)
    s+=path('M 164 402 L 273 448',TEAL,3,False,True)+path('M 390 402 L 284 448',TEAL,3,False,True)
    s+=text(82,619,'Связанные изменения\nСогласованность версий и проверок',25,MUTED)
    s+=path('M 612 536 H 555',TEAL,3,True,True)
    s+=rect(1375,211,497,479,'white',LINE,20,True)
    s+=text(1409,260,'Более широкий цикл доставки',28,INK,600)
    for x,lab in [(1430,'Dev'),(1590,'Test'),(1750,'Prod')]: s+=label_node('server',x,337,lab,25,.9,TEAL)
    s+=path('M 1514 364 H 1580',TEAL,2,True,True)+path('M 1674 364 H 1740',TEAL,2,True,True)
    s+=icon('human',1587,466,.9,BLUE)+text(1630,579,'Разрешения и проверки',24,BLUE,500,'middle')
    s+=text(1409,629,'Продвижение по подтверждённым\nрезультатам в нужной среде',25,MUTED)
    s+=path('M 1308 536 H 1361',TEAL,3,True,True)
    s+=rect(393,841,1133,135,'white',LINE,20,True)
    s+=icon('eye',429,869,1.1,TEAL)+path('M 515 906 H 582',TEAL,2,True,True)+icon('search',606,869,1.1,TEAL)
    s+=path('M 690 906 H 759',TEAL,2,True,True)+icon('document',784,869,1.1,TEAL)
    s+=text(907,888,'Обратная связь эксплуатации',29,INK,600)+text(907,931,'Сигнал → анализ → предложение исправления',25,MUTED)
    s+=path('M 960 794 V 824',TEAL,3,True,True)
    return s+footer('Пунктир обозначает исследование, а не обещанную готовность','Масштаб и сроки определяются фактами пилотов')

def pilot():
    s=head('Ближайшее действие','Ограниченный пилот превращает опыт в способность команды','Один класс реальных задач · один репозиторий · Dev · согласованные критерии и бюджет')
    s+=rect(48,213,410,635,'#edf3f7',BLUE,20)
    s+=text(82,268,'1. Выбрать задачи',31,BLUE,600)
    for x,y in [(119,321),(239,350),(180,441)]: s+=icon('tasks',x,y,1.3,BLUE)
    s+=text(83,602,'Ожидаемый результат\nСценарии проверки\nПолномочия и бюджет',29,INK)
    s+=pair(129,728,.9,False)
    s+=text(80,811,'Владелец эксперимента',24,BLUE,500)
    s+=path('M 468 529 H 535',TEAL,4)
    s+=rect(552,213,794,635,WASH,TEAL,20)+text(589,268,'2. Пройти несколько сопоставимых итераций',31,TEAL,600)
    for x,y,kind,lab in [(656,355,'agent','Запуск'),(1034,355,'eye','Наблюдение'),(1034,608,'search','Анализ'),(656,608,'tools','Изменение')]: s+=label_node(kind,x,y,lab,29,1.3,TEAL)
    s+=path('M 761 397 H 1020',TEAL,4)+path('M 1075 483 V 589',TEAL,4)+path('M 1026 653 H 771',TEAL,4)+path('M 695 599 V 475',TEAL,4)
    s+=icon('check',846,477,1.7,TEAL)+text(900,792,'Независимая проверка результата',27,TEAL,600,'middle')
    s+=path('M 1359 529 H 1420',TEAL,4)
    s+=rect(1438,213,434,635,'white',LINE,20)+text(1473,268,'3. Передать опыт',31,INK,600)
    s+=icon('books',1590,347,1.6,TEAL)+text(1477,519,'Методика\nСкилы и контекст\nРазбор ошибок',29,INK)
    for x in (1492,1622,1752): s+=icon('human',x,699,.8,BLUE)
    s+=text(1656,811,'Обучение команды',25,BLUE,500,'middle')
    s+=text(48,950,'Сохраняем опыт → доказываем самостоятельность → расширяемся по результатам',37,TEAL,600)
    return s+footer('Решение: выбрать задачи и выделить время инженеров на разбор','Числовые цели согласуем после исходных измерений')


# Warm editorial system; the diagram geometry stays independent of the portraits.
INK, MUTED, BLUE, TEAL, PURPLE, RED = '#292e32', '#605952', '#405c73', '#965038', '#796131', '#a53f37'
PAPER, LINE, WASH = '#fffdfb', '#e4cbbc', '#fff0e6'
PEACH, HONEY, BLUE_WASH = '#fff6ef', '#fff8e9', '#f1f5f7'


def rect(x,y,w,h,fill='white',stroke=LINE,r=16,dash=False,sw=2):
    if fill == '#edf3f7': fill=BLUE_WASH
    if fill == WASH: fill='url(#peach)'
    if fill == TEAL: fill='url(#copper)'
    return f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}" fill="{fill}" stroke="{stroke}" stroke-width="{sw}"'+(' stroke-dasharray="7 8"' if dash else '')+(' filter="url(#soft-shadow)"' if w>250 and h>100 else '')+'/>'


def path(d,color=TEAL,width=2.5,arrow=True,dash=False):
    marker='red-arrow' if color==RED else 'blue-arrow' if color==BLUE else 'purple-arrow' if color==PURPLE else 'arrow'
    return f'<path d="{d}" fill="none" stroke="{color}" stroke-width="{width}" stroke-linecap="round" stroke-linejoin="round"'+(f' marker-end="url(#{marker})"' if arrow else '')+(' stroke-dasharray="7 8"' if dash else '')+'/>'


def head(chapter,title,subtitle=''):
    return text(48,43,chapter.upper(),20,TEAL,600)+text(48,104,title,46,INK,600)+(text(48,147,subtitle,25,MUTED) if subtitle else '')


def avatar(who,x,y,size=90):
    kind={'man':'portrait-man','woman':'portrait-woman','lead':'portrait-lead','bot':'portrait-bot'}[who]
    return f'<use href="#{kind}" x="{x}" y="{y}" width="{size}" height="{size}"/>'


def icon(kind,x,y,scale=1,color=TEAL):
    if kind=='human': return avatar('man',x,y,64*scale)
    if kind=='agent': return avatar('bot',x,y,64*scale)
    return f'<g transform="translate({x},{y}) scale({scale})" style="color:{color}"><use width="64" height="64" href="#{kind}"/></g>'


def dot(x,y,color=TEAL,r=5):
    return f'<circle cx="{x}" cy="{y}" r="{r}" fill="{color}"/>'


def badge(x,y,label,state='base',size=18):
    color=BLUE if state=='base' else TEAL if state=='partial' else PURPLE
    shape=dot(x,y-6,color,5) if state!='target' else f'<circle cx="{x}" cy="{y-6}" r="5" fill="none" stroke="{color}" stroke-width="1.5"/>'
    return shape+text(x+15,y,label,size,color,500)


def platform(x,y,w=620,h=160,full=False):
    s=rect(x,y,w,h,TEAL,TEAL,18)
    s+=icon('platform',x+20,y+18,1.05,'white')
    s+=text(x+100,y+43,'Платформа агентной инженерии',30,'white',600)
    s+=text(x+100,y+77,'Agentic Engineering Platform · AEG',24,'white')
    s+=text(x+w/2,y+116,'Правила · Процесс change · Контекст · Исполнение',24,'white',400,'middle')
    if full: s+=text(x+w/2,y+148,'Проверки · История · Полномочия',22,'white',400,'middle')
    return s


def monitor(x,y,w=110,h=75,bot=True):
    s=rect(x,y,w,h,'url(#screen)',BLUE,9,False,1.5)
    s+=path(f'M {x+10} {y+12} H {x+w-10}',LINE,1,False)
    s+=path(f'M {x+w/2} {y+h} V {y+h+12} M {x+w/2-21} {y+h+12} H {x+w/2+21}',BLUE,2,False)
    s+=text(x+12,y+h/2+15,'›_',max(17,int(w*.18)),BLUE,600)
    if bot: s+=avatar('bot',x+w-42,y+20,32)
    return s


def stage_heading(x,y,num,title,status,width,highlight=False):
    s=rect(x,y,width,720,'url(#peach)' if highlight else 'white',TEAL if highlight else LINE,25,False,2 if highlight else 1.3)
    s+=text(x+24,y+43,f'0{num}',27,TEAL,600)+text(x+78,y+42,status,17,TEAL if highlight else MUTED,600)
    s+=text(x+24,y+89,title,29,INK,600)
    return s


def mini_cycle(x,y,w=658):
    s=text(x,y,'Учимся на каждом запуске',23,TEAL,600)
    step=w/5
    for i,(kind,label) in enumerate([('tasks','Задача'),('agent','Запуск'),('eye','Наблюдение'),('search','Анализ'),('tools','Изменение')]):
        cx=x+step*(i+.5)
        s+=icon(kind,cx-20,y+24,.62,TEAL)+text(cx,y+91,label,18,INK,500,'middle')
        if i<4: s+=path(f'M {cx+32} {y+44} H {cx+step-32}',TEAL,1.8)
    s+=path(f'M {x+w-step/2} {y+104} C {x+w-step/2} {y+140} {x+step*1.5} {y+140} {x+step*1.5} {y+104}',TEAL,1.8)
    s+=text(x+w*.61,y+146,'Меняем среду, процесс, контекст и навыки',18,MUTED,400,'middle')
    return s


def overview():
    s=head('Карта развития','От личной работы с агентом — к общей инженерной среде','Каждый этап добавляет возможности. Инженеры и их harness остаются частью системы.')
    s+=stage_heading(48,211,1,'Инженер + агент','СЕЙЧАС · ЗАВЕРШАЕМ',304)
    s+=stage_heading(378,211,2,'Инженеры + самостоятельные агенты','БЛИЖАЙШИЙ ФОКУС',744,True)
    s+=stage_heading(1148,211,3,'Команда агентов','ПОСЛЕ ОСВОЕНИЯ ЭТАПА 2',344)
    s+=stage_heading(1518,211,4,'Сквозная инженерия','ГОРИЗОНТ ГИПОТЕЗ',354)
    s+=avatar('man',78,341,99)+monitor(199,366,120,82)
    s+=text(200,500,'Человек ведёт сессию\nи проверяет результат',23,INK,500,'middle')
    s+=text(80,595,'Рабочая среда · Harness',21,BLUE,600)
    for i,(lab,kind) in enumerate([('Методики SDD','document'),('Скилы для\nразных моделей','tools'),('Обучение инженеров','books')]):
        y=643+i*76
        s+=icon(kind,82,y,.61,TEAL)+text(137,y+27,lab,20,INK,500)
    s+=text(79,884,'Опыт может повторить\nдругой инженер',21,TEAL,600)
    for i,who in enumerate(['man','woman','lead']):
        x=464+i*190
        s+=avatar(who,x,331,82)+monitor(x+85,352,83,59)
    s+=text(750,463,'Многие инженеры сохраняют свои harness',23,BLUE,500,'middle')
    s+=rect(413,489,674,202,'url(#peach)',LINE,18,False,1)
    s+=text(750,523,'Платформа агентной инженерии',28,TEAL,600,'middle')
    s+=text(750,553,'Agentic Engineering Platform · AEG',23,MUTED,400,'middle')
    s+=text(438,595,'Enterprise Knowledge Registry',21,INK,500)+text(438,627,'Enterprise Context Fabric',21,INK,500)
    s+=text(812,594,'SDLC · Runtime · Models',20,INK,500)+text(812,626,'MCP · Policies · AgentOps',20,INK,500)
    s+=text(438,665,'Основы уже работают; корпоративные слои развиваем',19,TEAL,500)
    for x in (608,717,826): s+=avatar('bot',x,701,60)
    s+=text(750,779,'Агенты сами исполняют согласованные задачи',21,TEAL,600,'middle')
    # An inset evolution diagram sits inside the emphasized stage.
    s+=mini_cycle(425,813,650)
    s+=text(750,994,'Выход: самостоятельность воспроизводится на серии задач',18,TEAL,600,'middle')
    s+=text(1174,351,'Инженеры задают цели\nи принимают результат',22,BLUE,500)
    s+=avatar('lead',1181,421,62)+monitor(1253,434,78,56)
    s+=rect(1174,529,292,51,'url(#peach)',LINE,12,False,1)+text(1320,562,'Общая платформа AEG',22,TEAL,600,'middle')
    for who,x,y in [('bot',1181,610),('bot',1362,610),('bot',1271,750)]: s+=avatar(who,x,y,74)
    s+=path('M 1262 646 H 1350',TEAL,2)+path('M 1218 692 Q 1218 750 1262 778',TEAL,2)+path('M 1400 692 Q 1400 750 1360 778',TEAL,2)
    s+=text(1218,600,'Автор',18,MUTED,400,'middle')+text(1400,600,'Ревью',18,MUTED,400,'middle')
    s+=text(1320,862,'Роли · зависимости\nобщий результат',23,INK,500,'middle')
    for x,who in [(1550,'woman'),(1713,'lead')]: s+=avatar(who,x,349,63)+monitor(x+65,360,60,44)
    for x,y in [(1565,472),(1735,472),(1649,605)]: s+=icon('git',x,y,1.0,TEAL)
    s+=path('M 1597 548 Q 1597 591 1655 620',TEAL,2,False,True)+path('M 1767 548 Q 1767 591 1710 620',TEAL,2,False,True)
    s+=text(1695,722,'Связанные системы\nДоставка изменений\nОбратная связь эксплуатации',22,INK,500,'middle')
    s+=text(1550,877,'Каждое расширение —\nотдельная гипотеза и пилот',21,PURPLE,500)
    # Stage transitions use their own rail, avoiding the actor illustrations.
    s+=path('M 350 252 H 367',TEAL,2)+path('M 1121 252 H 1137',TEAL,2)+path('M 1491 252 H 1507',TEAL,2,True,True)
    # The center stage extends below the other cards for its learning loop.
    s=s.replace('x="378" y="211" width="744" height="720"','x="378" y="211" width="744" height="797"')
    s+=text(48,987,'Выход: переносимый навык',20,TEAL,600)+text(1148,987,'Выход: выигрыш координации',20,TEAL,600)
    return s+footer('Главный переход: самостоятельность доказываем на реальных задачах в общей среде','')


def component(x,y,w,title,role,kind,status,state='base'):
    s=rect(x,y,w,128,'white',LINE,14,False,1)
    s+=icon(kind,x+16,y+23,.7,TEAL)
    s+=text(x+76,y+33,title,25,INK,600)
    s+=text(x+76,y+67,role,21,MUTED)
    s+=badge(x+81,y+104,status,state,18)
    return s


def architecture():
    s=head('2 / Устройство AEG','Что даёт агенту общая инженерная платформа','Целевая архитектура: существующие механизмы, их расширение и новые корпоративные слои')
    s+=badge(54,189,'Есть механизмы','base',18)+badge(291,189,'Расширяем основы','partial',18)+badge(559,189,'Целевой компонент','target',18)
    columns=[(48,540,'ЗНАТЬ','Знание и контекст'),(628,580,'ДЕЙСТВОВАТЬ','Процесс и управление'),(1248,624,'ИСПОЛНЯТЬ','Среда и интеграции')]
    for x,w,kicker,title in columns:
        s+=rect(x,210,w,606,'url(#peach)',LINE,23,False,1)
        s+=text(x+24,249,kicker,18,TEAL,600)+text(x+24,288,title,32,INK,600)
    s+=path('M 589 268 H 615',TEAL,2)+path('M 1208 268 H 1235',TEAL,2)
    data=[
    (72,322,492,'Enterprise Knowledge Registry','Версии знаний, стандартов и скилов','books','Целевой реестр; проектные основы есть','partial'),
    (72,481,492,'Enterprise Context Fabric','Контекст задачи из корпоративных источников','search','Основы поиска и Context Pack есть','partial'),
    (72,640,492,'External Knowledge Gateway','Проверенные внешние знания в контур','shield','Целевой компонент','target'),
    (652,322,532,'SDLC Control Plane','OpenSpec change · задачи · решения','tasks','Механизмы SDD и очереди есть','base'),
    (652,481,532,'Identity & Policy','Кто действует · что разрешено · границы','shield','Правила и политики доступа есть','base'),
    (652,640,532,'AgentOps','Ход работы · причины сбоев · стоимость','eye','Журналы и история есть','base'),
    (1272,322,576,'Execution Fabric','Harness · managed runtime · sandbox','server','Основы исполнения и образы есть','base'),
    (1272,481,576,'Model Gateway & Registry','Модель и профиль под класс задачи','agent','Каталог и подключение моделей есть','base'),
    (1272,640,576,'MCP / A2A','Инструменты / взаимодействие агентов','platform','MCP работает · A2A целевой','partial')]
    for row in data: s+=component(*row)
    s+=rect(48,849,1824,119,'url(#peach)',TEAL,19,False,1.5)
    s+=icon('check',78,880,.9,TEAL)+text(163,891,'Quality & Evidence',29,TEAL,600)
    s+=text(163,930,'Сборка · тесты · сценарии на точном SHA · Dev-проверка · независимое ревью · приёмка',26,INK)
    s+=badge(1428,889,'Механизмы проверок есть','base',20)
    return s+footer('Статус относится к отдельным механизмам, а не к зрелости полного корпоративного слоя','Источник статусов и границы — в документе')


def knowledge():
    s=head('2 / Как агент получает нужное знание','Знание компании становится контекстом конкретной задачи','Рабочее различие: Registry управляет знанием; Fabric собирает нужные версии для текущего change')
    s+=rect(48,226,487,540,'url(#peach)',LINE,23,False,1)
    s+=icon('books',81,258,1.1,TEAL)+text(175,291,'Enterprise',30,TEAL,600)+text(175,332,'Knowledge Registry',30,TEAL,600)
    s+=text(82,395,'Управляемая библиотека',27,INK,600)
    for i,(lab,sub) in enumerate([('Стандарты и решения','Владелец · версия · применимость'),('Методики и скилы','Модель · задача · проверенный опыт'),('Документация зависимостей','Источник · доверие · актуальность')]):
        y=447+i*96
        s+=dot(88,y-6,TEAL,4)+text(104,y,lab,24,INK,500)+text(104,y+34,sub,20,MUTED)
    s+=badge(87,738,'Целевой реестр; проектные знания есть','partial',19)
    s+=rect(619,226,595,540,'url(#peach)',LINE,23,False,1)
    s+=icon('search',649,258,1.1,TEAL)+text(744,291,'Enterprise',30,TEAL,600)+text(744,332,'Context Fabric',30,TEAL,600)
    s+=text(653,395,'Сборка контекста задачи',27,INK,600)
    s+=text(654,449,'Код · spec · ADR · API · зависимости',24,INK,500)
    s+=text(654,493,'Поиск → отбор → версии → полномочия',23,INK)
    s+=path('M 675 527 H 1158',LINE,1,False)
    s+=rect(654,551,522,128,'white',LINE,14,False,1)
    s+=text(678,589,'Context Pack',29,TEAL,600)+text(678,624,'Источники + версии / SHA + доступ',23,INK)+text(678,655,'Можно проверить, что именно увидел агент',20,MUTED)
    s+=badge(658,738,'Поиск и Context Pack уже есть','partial',20)
    s+=path('M 547 492 H 607',TEAL,2.5)+text(575,458,'Знание',19,TEAL,500,'middle')
    s+=path('M 1226 614 H 1290',TEAL,2.5)
    s+=avatar('bot',1369,267,174)+text(1456,497,'Самостоятельный агент',31,TEAL,600,'middle')
    s+=rect(1310,542,562,224,'white',LINE,23,False,1)
    s+=text(1340,586,'Согласованный change',29,INK,600)+text(1340,631,'Намерение · требования · задачи',26,INK)+text(1340,677,'Критерии проверки и границы действий',23,MUTED)+text(1340,721,'Исполнение в harness / runtime',25,BLUE,500)
    s+=rect(48,819,1824,148,HONEY,LINE,20,False,1)
    s+=avatar('woman',76,842,91)+text(192,862,'Разбор запуска возвращается в знания команды',31,TEAL,600)
    s+=text(192,906,'Журнал → причина сбоя → новая методика / скил → проверка → новая версия в Registry',25,INK)
    s+=text(192,941,'Внешние документы поступают через Knowledge Gateway с проверкой источника и версии',23,MUTED)
    return s+footer('Выбор контекста и соблюдение прав нужны и инженеру с harness, и самостоятельному агенту','Определения Registry / Fabric — рабочая модель')


def protocols():
    s=head('2 → 3 / Как соединяются участники','MCP даёт инструменты; A2A связывает самостоятельных агентов','Общие контекст, политики и проверки сопровождают оба вида взаимодействия')
    s+=rect(48,221,880,724,'url(#peach)',LINE,25,False,1)
    s+=rect(992,221,880,724,HONEY,LINE,25,False,1)
    s+=text(80,273,'MCP · Model Context Protocol',34,TEAL,600)+badge(83,314,'Подключение enterprise-git-platform работает','base',21)
    s+=text(1024,273,'A2A · Agent2Agent',34,PURPLE,600)+badge(1027,314,'Целевой интерфейс взаимодействия','target',21)
    s+=avatar('bot',393,361,147)+text(468,549,'Агент использует инструмент',28,INK,600,'middle')
    s+=path('M 468 571 V 656',TEAL,3,False)+dot(468,656,TEAL,3)+path('M 183 656 H 732',TEAL,2,False)
    for x,kind,lab in [(147,'git','Git / MR'),(421,'server','CI/CD'),(696,'books','Знания / API')]:
        s+=path(f'M {x+36} 656 V 690',TEAL,2)+icon(kind,x,702,1.1,TEAL)+text(x+35,813,lab,25,INK,500,'middle')
    s+=text(81,888,'Данные и действия: поиск, чтение, запись, проверки',24,MUTED)
    s+=avatar('bot',1060,437,139)+avatar('bot',1651,437,139)
    s+=text(1130,628,'Агент команды А',26,INK,600,'middle')+text(1721,628,'Агент команды Б',26,INK,600,'middle')
    s+=path('M 1214 478 C 1350 418 1520 418 1634 478',PURPLE,2.5)
    s+=path('M 1634 537 C 1520 597 1350 597 1214 537',PURPLE,2.5)
    s+=text(1424,396,'Обнаружение и делегирование',23,PURPLE,500,'middle')+text(1424,675,'Статус · контекст · результат',25,PURPLE,500,'middle')
    s+=rect(1032,716,800,112,'white',LINE,16,False,1)
    s+=text(1432,758,'Каждый агент использует свои инструменты через MCP',24,INK,500,'middle')+text(1432,800,'Общий change связывает роли и зависимости',24,INK,500,'middle')
    s+=text(1026,888,'Протокол не заменяет процесс, полномочия и приёмку',24,MUTED)
    return s+footer('Полноценная координация осваивается после устойчивого исполнения задач','A2A — часть видения; реализация не подтверждена')


def evolution():
    s=head('2 / Метод развития самостоятельности','Развиваем среду через наблюдаемые запуски','Анализируем и процесс, и результат. Изменение проверяем повтором и переносом на новые задачи.')
    cx,cy,rr=590,574,267
    s+=f'<circle cx="{cx}" cy="{cy}" r="292" fill="url(#halo)"/>'
    nodes=[(590,271,'tasks','Задача','Критерии · границы'),(866,480,'agent','Запуск','Версии условий'),(759,792,'eye','Наблюдение','Ход работы · результат'),(421,792,'search','Анализ','Причина · потери'),(314,480,'tools','Изменение','Проверяемая гипотеза')]
    arcs=['M 710 315 C 880 310 1010 330 1010 500 Q 1010 523 986 523','M 922 608 C 935 687 910 751 879 790','M 639 862 C 610 884 570 884 541 862','M 301 790 C 264 743 250 674 258 609','M 314 438 C 420 399 764 399 866 438']
    for d in arcs:s+=path(d,TEAL,3)
    for x,y,kind,label,sub in nodes:
        s+=rect(x-108,y-30,216,147,'white',LINE,22,False,1.2)
        s+=icon(kind,x-25,y-7,.82,TEAL)+text(x,y+76,label,25,INK,600,'middle')+text(x,y+106,sub,17,MUTED,400,'middle')
    s+=avatar('woman',482,458,98)+avatar('lead',604,458,98)
    s+=text(cx,603,'Разбираем опыт',28,TEAL,600,'middle')+text(cx,649,'Сохраняют знание\nдля следующего запуска',24,INK,500,'middle')
    s+=text(1070,272,'Что меняем по результатам',33,INK,600)
    for i,(kind,title,sub) in enumerate([('platform','Платформу и инструменты','Надёжность действий и проверок'),('tasks','Процесс change','Постановка, остановки, согласования'),('books','Registry и Context Fabric','Знание, источники, состав контекста'),('harness','Harness, скилы, модель','Метод работы и профиль исполнения'),('human','Обучение инженеров','Постановка, наблюдение, приёмка')]):
        y=314+i*123
        s+=rect(1070,y,802,104,'url(#peach)',LINE,14,False,1)
        s+=icon(kind,1091,y+20,.83,TEAL)+text(1180,y+36,title,28,INK,600)+text(1180,y+77,sub,23,MUTED)
    s+=text(48,974,'Выход: серия проверенных задач и понятные условия, при которых самостоятельность воспроизводится',27,TEAL,600)
    return s+footer('Повтор после разбора подтверждает исправление; новые задачи проверяют переносимость','Опыт возвращается в Registry и методики')

BUILDERS=[overview,practice,shared,architecture,knowledge,protocols,lifecycle,evolution,autonomy,cooperation,horizon,pilot]
TITLES=['Карта развития инженерной работы с AI','Перенос личной практики в команду','Общая среда для инженеров и самостоятельных агентов','Компоненты целевой архитектуры AEG','Knowledge Registry и Context Fabric','MCP и A2A: инструменты и агенты','Полный жизненный цикл change','Цикл развития самостоятельности','Решения человека и ручные спасения','Координация команды агентов','Горизонты сквозной инженерии','Ограниченный пилот']
NOTES=[['Общая карта показывает накопление возможностей, а не исчезновение старого способа работы. Сейчас инженер один на один с агентом осваивает методики, SDD, скилы для разных моделей и проверку результата.', 'Второй этап выделен. Здесь многие инженеры сохраняют свои harness, но получают общую среду. Самостоятельные агенты используют ту же платформу и выполняют согласованные задачи между обязательными решениями человека.', 'Название расшифровано: Agentic Engineering Platform, платформа агентной инженерии, AEG. В центре показаны её ключевые слои: Knowledge Registry, Context Fabric, процесс change, исполнение, модели, MCP, политики и наблюдение. Платформа уже создана; полнота целевых корпоративных слоёв различается.', 'Внутри этапа показан цикл: задача, запуск, наблюдение, анализ, изменение и новый запуск. Учится вся среда: процессы, контекст, инструменты, модели, скилы и инженеры.', 'Третий этап добавляет координацию ролей и зависимостей ради общего результата. Четвёртый расширяет границы в сторону нескольких систем, доставки и обратной связи эксплуатации. Там пока гипотезы, каждую подтверждаем пилотом.'], ['Что останется после текущего этапа у команды? Пройдите по рисунку слева направо: практика одного инженера, разбор, общие материалы и работа других инженеров.', 'Harness объединяет агента с инструментами и инструкциями. SDD связывает намерение с согласованными требованиями, задачами и сценариями проверки. Инженер должен уметь уточнить постановку, дать нужные версии контекста, заметить зацикливание и проверить сам результат.', 'Скил проверяется в сочетании с моделью, классом задачи и средой исполнения. Его перенос на новую модель проверяем отдельно. Разбираем успешные и неуспешные запуски, записываем причины и ограничения метода.', 'Критерий выхода: инженер, который не создавал методику, проходит репрезентативный change; другой инженер независимо проверяет сценарии. Обучение идёт через практику, разбор ошибки и повтор.'], ['Здесь увеличен второй этап. Слева инженеры со своими harness, справа самостоятельные агенты. Обе группы используют одну организационную среду.', 'AEG предоставляет правила и полномочия, процесс изменения, контекст и наблюдение. Это наш существующий проект. MCP уже даёт доступ к принятым capability. Наличие механизмов само по себе не является доказательством устойчивой автономности полного lifecycle.', 'Человек продолжает работать с агентом в своём инструменте. Самостоятельный агент выполняет согласованную задачу между обязательными человеческими решениями. Для обоих нужны одинаково достоверные проверки, версии требований и след выполнения.', 'Результат — готовность конкретного change на точной версии. Начальный пилот ограничиваем одним репозиторием и Dev; приёмку сохраняем за человеком.'], ['AEG раскрыта как три группы возможностей и общий слой качества. Это карта целевых ролей компонентов, а не утверждение, что каждый из них уже реализован как отдельный сервис.', 'Знать: Enterprise Knowledge Registry хранит управляемое знание — стандарты, решения, методики, скилы и документацию. Нужны версии, владельцы, происхождение, доступ и область применимости. Проектные документы и решения уже есть; единый корпоративный реестр пока целевая зрелость. Enterprise Context Fabric собирает актуальный контекст конкретной задачи из знаний и мастер-систем. Поиск и Context Pack — существующие основы; полнота корпоративной фабрики ещё не подтверждена.', 'External Knowledge Gateway вводит внешнюю документацию и сведения о зависимостях через проверку источника, версии, классификации и срока актуальности. Это целевой компонент, отдельный от внутреннего хранения и сборки контекста.', 'Действовать: SDLC Control Plane проводит change от намерения через анализ и согласование до исполнения и приёмки. Identity & Policy связывает человека, агентскую роль, задачу, разрешения и действия. AgentOps даёт журнал работы, историю и материал для анализа. В этой группе есть принятые механизмы SDD, политик, очереди и наблюдения; наличие механизмов не доказывает устойчивость полного процесса.', 'Исполнять: Execution Fabric объединяет harness, managed runtime, образы, изоляцию и доступные места исполнения. Общие правила не означают обязательное исполнение на одном сервере. Model Gateway & Registry хранит модели, подключения и профили; полнота маршрутизации и финансового контроля развивается. MCP связывает агентов с инструментами; A2A — целевое взаимодействие между агентными системами.', 'Снизу Quality & Evidence: сборка, тесты, сценарии на точном SHA, Dev-проверка, независимое ревью и человеческая приёмка. Значки показывают основания реализации из документов и живой проекции, а не результаты нового системного прогона.'], ['Здесь раскрыта разница между знанием и контекстом. Registry отвечает за то, что организация знает и как этим управляет. Fabric отвечает за то, что конкретная задача должна дать агенту сейчас. Это рабочее определение, предложенное для обсуждения.', 'В Registry сохраняются стандарты, решения, методы и скилы с владельцами, версиями и областью применимости. Разобранная неудача превращается в проверенное знание. Универсальность скила не предполагается: фиксируем модель, harness и класс задач.', 'Fabric объединяет Registry с текущими корпоративными источниками: кодом, спецификациями, ADR, API, зависимостями. Отбор учитывает разрешения и нужную версию. Агент получает Context Pack с происхождением и идентификаторами версий, а не просто большой текст без источников.', 'Намерение и согласованный change определяют, какой контекст нужен. Журналы следующего запуска показывают, был ли он достаточен. После разбора новая версия метода возвращается в Registry и используется в последующих задачах.', 'Внешнее знание приходит через отдельный Gateway. У внешней документации особенно важны версия библиотеки и доверие к источнику. Полный корпоративный слой — цель; семантический поиск и Context Pack уже имеют основания в принятой спецификации.'], ['Разница двух связей показана геометрией. Слева MCP связывает агента с инструментами и данными: Git, MR, CI/CD, знания и API. Этот канал уже используется в нашем enterprise-git-platform.', 'Справа A2A связывает самостоятельные агентные системы: обнаружение, делегирование, обмен статусом, контекстом и результатами. Он показан как целевой интерфейс, поскольку работающая интеграция в рамках этой задачи не подтверждена.', 'Каждый агент продолжает использовать свои инструменты. A2A не является условием первого самостоятельного запуска и не равен всей мультиагентной архитектуре. Сначала доказываем воспроизводимое исполнение задач, потом нужную координацию.', 'Общий change, роли, зависимости, права, наблюдение и проверки остаются задачами платформы. Выбор протокола сам по себе не задаёт правила приёмки. Конкретная реализация координации требует отдельного проектирования.'], ['Пройдите по верхнему ряду слева направо, затем по нижнему справа налево. Это один change, а не новый тип сущности.', 'Начинаем с намерения и предварительного анализа: ищем источники, оцениваем влияние, формулируем вопросы. Постановка включает proposal, design, spec и tasks. Человек принимает требования до исполнения.', 'Агент выполняет задачи, создаёт код и MR, запускаются сборка и тесты по точной версии, затем проверка фактической версии на Dev. Независимое ревью и приёмка опираются на доказательства. Sync/archive сохраняет принятые знания.', 'Ошибка проверки возвращает работу на исправление. Изменение требований возвращается на новое согласование. Полный след связывает намерение, задачи, запуски и результаты; статус агента не заменяет проверки.'], ['Цикл развития среды отделён от исправления кода внутри одного change. Инженеры выбирают задачу, фиксируют условия, запускают, наблюдают, анализируют процесс и результат, меняют нужный слой и повторяют.', 'Наблюдение должно показать реальные действия, ответы инструментов, проверки и ручные спасения. Анализ различает слабую постановку, недостаточный контекст, поломку инструмента, ограничения модели и проблемы процесса. Повтор без объяснения причины не создаёт знания.', 'Справа перечислены изменяемые слои: платформа; процесс change; Registry и Context Fabric; harness, скилы, модель; обучение инженеров. Фиксируем гипотезу и ожидаемый эффект. По возможности меняем один существенный фактор; если их несколько, ограничиваем причинный вывод.', 'Повтор разобранной задачи проверяет исправление известной проблемы. Другие задачи того же класса проверяют переносимость. Учитываем все попытки, затраты и помощь инженера, а не только удачный финальный запуск.', 'Опыт сохраняется в Registry, методиках, скилах и правилах сборки контекста. Если меняем поведение платформы, оформляем обычный change. Требования и значимые риски согласует человек.'], ['Синие человечки — нормальные обязательные решения. Красные связи — ручные спасения, которые нужно учитывать отдельно.', 'Самостоятельность оцениваем внутри разрешённых границ, между согласованием требований и приёмкой. Разрешение значимого риска тоже остаётся человеческим решением.', 'Ручное исправление кода, перенос контекста или восстановление маршрута исполнения фиксируем с причиной и временем. Независимая проверка защищает от красивого, но неверного отчёта агента.', 'Готовность к расширению подтверждает серия сопоставимых задач: качество, частота спасений, полное время и стоимость всех попыток, переносимость. Сначала снимаем исходный уровень; потом согласуем цели. Неизвестная стоимость остаётся неизвестной.'], ['Теперь меняется связь между агентами: они вместе выполняют один change. Это пример распределения ролей, а не принятое архитектурное решение.', 'Планирование создаёт задачи и зависимости; архитектура, реализация, тестирование и ревью используют общий контекст. Каждая задача имеет ответственного, результат проверяет независимая роль, замечание возвращается автору.', 'Инженеры и их harness никуда не исчезают. Они задают цели, ведут часть работы, разбирают сбои и принимают результат. Платформа связывает оба режима.', 'Добавляем роли для подтверждённой потребности: компетенции, независимая проверка или параллельная работа. Сравниваем с исходным режимом на сопоставимых change, включая издержки координации. Протокол и топология решаются отдельно.'], ['Дальняя перспектива показана пунктиром. Здесь нет обещания полного автономного production или календарного срока.', 'Первое расширение — несколько связанных репозиториев и систем. Требуются согласованность версий, проверки общего изменения и управляемое восстановление.', 'Второе — более широкий цикл доставки. Проверяем фактическую версию в каждой среде; права, риски и обязательные человеческие решения остаются явными.', 'Третье — обратная связь эксплуатации: сигнал, анализ и предложение исправления. Нужно доказать связь сигнала с причиной и качество исправления, ограничить ошибочные повторяющиеся действия.', 'Направления могут развиваться по потребности. Имеющиеся инструменты multi-repo можно применять, но готовность полного процесса доказываем отдельно.'], ['Ближайшее действие — ограниченный пилот на уже созданной AEG. Инженеры участвуют в нём как владельцы опыта, постановщики и независимые проверяющие.', 'Выбираем один класс реальных задач в одном репозитории, определяем сценарии, полномочия, время инженеров и бюджет запусков. Фиксируем версии модели, harness, скилов, контекста и постановки.', 'Проходим несколько сопоставимых итераций, разбираем причины, проверяем перенос на новых задачах. Сохраняем улучшения в методике и материалах команды.', 'Решение аудитории: выбрать задачи и выделить время на разбор. Финал: сохраняем опыт, доказываем самостоятельность, расширяемся по результатам.']]

import base64, json

# Keep the portrait atlas unmodified; SVG viewBox controls composition.
ATLAS='data:image/png;base64,'+base64.b64encode((ROOT/'assets/portraits.png').read_bytes()).decode()
DEFS=DEFS.replace('<defs>','<defs>\n<linearGradient id="peach" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#fffaf6"/><stop offset="1" stop-color="#ffebdf"/></linearGradient><linearGradient id="copper"><stop stop-color="#a86247"/><stop offset="1" stop-color="#894731"/></linearGradient><linearGradient id="screen" x1="0" y1="0" x2="0" y2="1"><stop stop-color="#fffdfb"/><stop offset="1" stop-color="#e6edf0"/></linearGradient><radialGradient id="halo"><stop stop-color="#fffdfb"/><stop offset=".65" stop-color="#fff0d8"/><stop offset="1" stop-color="#fffdfb" stop-opacity="0"/></radialGradient><filter id="soft-shadow" x="-10%" y="-10%" width="120%" height="130%"><feDropShadow dx="0" dy="5" stdDeviation="6" flood-color="#86543a" flood-opacity=".055"/></filter>')
for old_color,new_color in [('#00675c',TEAL),('#235b88',BLUE),('#64418a',PURPLE),('#a33d36',RED),('#e8f3ef','#fff0e6'),('#edf3f7',BLUE_WASH)]:
    DEFS=DEFS.replace(old_color,new_color)
DEFS=re.sub(r'<symbol id="human".*?</symbol>','<symbol id="human" viewBox="0 0 64 64"><use href="#portrait-man" width="64" height="64"/></symbol>',DEFS,flags=re.S)
DEFS=re.sub(r'<symbol id="agent".*?</symbol>','<symbol id="agent" viewBox="0 0 64 64"><use href="#portrait-bot" width="64" height="64"/></symbol>',DEFS,flags=re.S)
DEFS=re.sub(r'<symbol id="harness".*?</symbol>', '<symbol id="harness" viewBox="0 0 64 64"><g fill="none" stroke="currentColor" stroke-width="1.4"><rect x="3" y="5" width="58" height="43" rx="6" fill="url(#screen)"/><path d="M 3 15 H 61 M 21 57 H 43 M 32 48 V 57 M 12 23 L 19 29 L 12 35 M 25 35 H 30"/></g><use href="#portrait-bot" x="34" y="18" width="25" height="25"/></symbol>',DEFS,flags=re.S)
DEFS=DEFS.replace('markerWidth="9" markerHeight="9" refX="8" refY="4.5"','markerUnits="userSpaceOnUse" markerWidth="11" markerHeight="11" refX="8" refY="4.5"')
portrait_defs=''.join(f'<symbol id="portrait-{who}" viewBox="{x} {y} 585 585"><clipPath id="portrait-clip-{who}"><circle cx="{x+292.5}" cy="{y+292.5}" r="265"/></clipPath><use href="#aeg-portrait-atlas" clip-path="url(#portrait-clip-{who})"/></symbol>' for who,x,y in [('man',40,35),('woman',648,35),('bot',35,627),('lead',643,627)])
DEFS=DEFS.replace('</defs>',portrait_defs+'</defs>')

# Round orthogonal turns; endpoints and arrow direction are preserved.
def rounded_route(d,radius=14):
    if any(c in d for c in 'CQAZ') or d.count('M')!=1: return d
    tokens=re.findall(r'[MHVL]|-?\d+(?:\.\d+)?',d)
    points=[]; i=0; x=y=0
    try:
        while i<len(tokens):
            op=tokens[i]; i+=1
            if op in ('M','L'): x,y=float(tokens[i]),float(tokens[i+1]); i+=2
            elif op=='H': x=float(tokens[i]); i+=1
            elif op=='V': y=float(tokens[i]); i+=1
            else:return d
            points.append((x,y))
        if len(points)<3:return d
        import math
        new=f'M {points[0][0]} {points[0][1]}'
        for a,b,c in zip(points,points[1:],points[2:]):
            l1=math.dist(a,b);l2=math.dist(b,c)
            if not l1 or not l2:continue
            r=min(radius,l1/3,l2/3)
            p=(b[0]+(a[0]-b[0])*r/l1,b[1]+(a[1]-b[1])*r/l1)
            q=(b[0]+(c[0]-b[0])*r/l2,b[1]+(c[1]-b[1])*r/l2)
            new+=f' L {p[0]} {p[1]} Q {b[0]} {b[1]} {q[0]} {q[1]}'
        return new+f' L {points[-1][0]} {points[-1][1]}'
    except (ValueError,IndexError):return d

old_path=path
def path(d,*args,**kwargs):return old_path(rounded_route(d),*args,**kwargs)

svgs=[];html_svgs=[]
for i,(builder,title) in enumerate(zip(BUILDERS,TITLES),1):
    body=builder()
    prefix=f's{i}-'
    svg=f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1920 1080" role="img" aria-label="{escape(title)}"><title>{escape(title)}</title><style>text{{font-family:Arial,Helvetica,sans-serif}}</style>{DEFS}<rect width="1920" height="1080" fill="{PAPER}"/>{body}</svg>'
    # The atlas is shared by all slides in HTML and embedded once in each SVG file.
    svg=svg.replace('id="','id="'+prefix).replace('href="#','href="#'+prefix).replace('url(#','url(#'+prefix)
    svg=svg.replace(f'href="#{prefix}aeg-portrait-atlas"','href="#aeg-portrait-atlas"')
    svg=svg.replace('<use href="#aeg-portrait-atlas"', '<use width="1254" height="1254" href="#aeg-portrait-atlas"')
    html_svgs.append(svg)
    image=f'<image id="aeg-portrait-atlas" href="{ATLAS}" width="1254" height="1254"/>'
    svg=svg.replace('<defs>','<defs>'+image,1)
    svgs.append(svg)
    (FIGURES/f'slide-{i:02}.svg').write_text(svg)
(ROOT/'roadmap-overview.svg').write_text(svgs[0])
(ROOT/'aeg-components.svg').write_text(svgs[3])
sections=''.join(f'<section id="slide-{i}" class="slide{" active" if i==1 else ""}" aria-label="{escape(title)}"{ " hidden" if i!=1 else ""}>{svg}</section>' for i,(title,svg) in enumerate(zip(TITLES,html_svgs),1))
css='''*{box-sizing:border-box}body{margin:0;background:#f1ebe6;color:#292e32;font-family:Arial,Helvetica,sans-serif}.toolbar{min-height:48px;display:flex;align-items:center;justify-content:space-between;padding:12px 24px;gap:20px;font-size:14px}.toolbar a{color:#965038}.toolbar strong{letter-spacing:.07em}.stage{width:min(calc(100vw - 32px),calc((100dvh - 116px)*16/9),1920px);aspect-ratio:16/9;margin:auto;background:#fffdfb;box-shadow:0 14px 50px #84553c13}.slide{display:none;width:100%;height:100%}.slide.active{display:block}.slide svg{width:100%;height:100%;display:block}.controls{display:flex;flex-wrap:wrap;align-items:center;justify-content:center;gap:10px;padding:14px;font-size:14px}button,.controls a{font:inherit;padding:8px 12px;background:#fffdfb;border:1px solid #b8947e;border-radius:9px;color:#292e32;cursor:pointer;text-decoration:none}button:disabled{opacity:.5;cursor:default}button:focus-visible,a:focus-visible{outline:3px solid #965038;outline-offset:3px}#counter{min-width:65px;text-align:center;font-variant-numeric:tabular-nums}.notes{position:fixed;inset:6% 10%;padding:30px;z-index:5;background:#fffdfb;border:2px solid #965038;border-radius:20px;overflow:auto;font-size:19px;line-height:1.6;box-shadow:0 20px 80px #292e3240}.notes[hidden]{display:none}.notes h2{font-size:30px}.notes button{float:right}.notes p{margin:18px 0}.notes a{color:#965038}.sr-only{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}@media(max-width:700px){.toolbar{font-size:12px;padding:12px}.stage{width:100vw;margin-top:16px}.controls{font-size:13px}.notes{inset:12px;padding:20px}.toolbar strong{max-width:55%}}@media print{@page{size:1920px 1080px;margin:0}body{background:white;-webkit-print-color-adjust:exact;print-color-adjust:exact}.toolbar,.controls,.notes{display:none!important}.stage{width:1920px;aspect-ratio:auto;margin:0;box-shadow:none}.slide,.slide.active{display:block;width:1920px;height:1080px;break-after:page}.slide:last-child{break-after:auto}}'''
script='''(() => {
    const slides = [...document.querySelectorAll('.slide')];
    const notes = __NOTES__;
    const notesPanel = document.getElementById('notes');
    let current = 0, returnFocus = null;
    function renderNotes() { const target=document.getElementById('notes-content'); target.replaceChildren(...notes[current].map(value=>{ const p=document.createElement('p');p.textContent=value;return p; })); }
    function show(index) { current=Math.max(0,Math.min(slides.length-1,index));slides.forEach((slide,i)=>{slide.classList.toggle('active',i===current);slide.hidden=i!==current;});document.getElementById('position').textContent=`${current+1} / ${slides.length}`;document.getElementById('previous').disabled=current===0;document.getElementById('next').disabled=current===slides.length-1;document.getElementById('drawing-link').href=`figures/slide-${String(current+1).padStart(2,'0')}.svg`;renderNotes(); }
    function navigate(index) { const target=Math.max(0,Math.min(slides.length-1,index));show(target);location.hash=String(target+1); }
    function toggleNotes(open) { if(open)returnFocus=document.activeElement;notesPanel.hidden=!open;document.getElementById('notes-button').setAttribute('aria-expanded',String(open));if(open)document.getElementById('close-notes').focus();else if(returnFocus)returnFocus.focus(); }
    document.getElementById('previous').onclick=()=>navigate(current-1);document.getElementById('next').onclick=()=>navigate(current+1);document.getElementById('notes-button').onclick=()=>toggleNotes(notesPanel.hidden);document.getElementById('close-notes').onclick=()=>toggleNotes(false);document.getElementById('print').onclick=()=>window.print();
    async function fullscreen() { try { if(document.fullscreenElement)await document.exitFullscreen();else await document.documentElement.requestFullscreen(); }catch{} }
    document.getElementById('fullscreen').onclick=fullscreen;
    document.addEventListener('keydown',e=>{if(e.key==='Escape'&&!notesPanel.hidden){toggleNotes(false);return;}if(!notesPanel.hidden){if(e.key==='Tab'){const nodes=[...notesPanel.querySelectorAll('button,a')];const first=nodes[0],last=nodes.at(-1);if(e.shiftKey&&document.activeElement===first){e.preventDefault();last.focus();}else if(!e.shiftKey&&document.activeElement===last){e.preventDefault();first.focus();}}return;}if(e.altKey||e.ctrlKey||e.metaKey||/INPUT|TEXTAREA|SELECT/.test(e.target.tagName)||e.target.isContentEditable)return;if(['ArrowRight','PageDown'].includes(e.key)){e.preventDefault();navigate(current+1);}else if(['ArrowLeft','PageUp'].includes(e.key)){e.preventDefault();navigate(current-1);}else if(e.key==='Home'){navigate(0);}else if(e.key==='End'){navigate(slides.length-1);}else if(e.key.toLowerCase()==='n'){toggleNotes(true);}else if(e.key.toLowerCase()==='f'){fullscreen();}});
    function fromHash() { const number=Number(location.hash.slice(1));show(Number.isFinite(number)&&number>0?number-1:0); }
    window.addEventListener('hashchange',fromHash);fromHash();
})();'''.replace('__NOTES__',json.dumps(NOTES,ensure_ascii=False))
html=f'''<!doctype html><html lang="ru"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>AEG — платформа агентной инженерии</title><style>{css}</style></head><body><svg aria-hidden="true" width="0" height="0" style="position:absolute"><defs><image id="aeg-portrait-atlas" href="{ATLAS}" width="1254" height="1254"/></defs></svg><header class="toolbar"><strong>ПЛАТФОРМА АГЕНТНОЙ ИНЖЕНЕРИИ</strong><a href="roadmap.md">Документ и критерии переходов</a></header><main class="stage" aria-label="Развитие инженерной работы с AI">{sections}</main><nav class="controls" aria-label="Управление презентацией"><button id="previous" aria-label="Предыдущий слайд">←</button><span id="counter" aria-live="polite"><span class="sr-only">Слайд </span><span id="position">1 / {len(TITLES)}</span></span><button id="next" aria-label="Следующий слайд">→</button><button id="notes-button" aria-controls="notes" aria-expanded="false">Заметки · N</button><button id="fullscreen">Полный экран · F</button><a id="drawing-link" href="figures/slide-01.svg" target="_blank" rel="noopener">Рисунок отдельно ↗</a><button id="print">Печать / PDF</button></nav><aside id="notes" class="notes" role="dialog" aria-modal="true" aria-label="Заметки выступающего" hidden><button id="close-notes">Закрыть · Esc</button><h2>Заметки выступающего</h2><div id="notes-content"></div><p><a href="speaker_notes.md">Все заметки и ответы на вопросы</a></p></aside><script>{script}</script></body></html>'''
(ROOT/'roadmap.html').write_text(html)
lines=['# AEG: заметки для выступления','','Формат: живое выступление на 18–22 минуты. Общая карта объясняет этапы, следующие рисунки раскрывают устройство платформы и метод её освоения. На слайдах используются иллюстрации участников; подписи и связи сохранены в SVG.','', 'Открыть [HTML](roadmap.html). ←/→ — слайды, N — заметки, F — полный экран. Отдельные рисунки: [карта](roadmap-overview.svg), [архитектура](aeg-components.svg). [PDF](roadmap.pdf).','','## Логика рассказа','','Переносимый навык инженера → общая среда → компоненты AEG → знание, контекст и интеграции → полный change → развитие самостоятельности → координация → расширение по результатам.','','Три сообщения: инженеры и harness остаются; знание и опыт становятся активом организации; самостоятельность подтверждается серией проверенных задач.','']
for i,(title,notes) in enumerate(zip(TITLES,NOTES),1):
    lines += [f'## Слайд {i}. {title}','']
    for j,note in enumerate(notes): lines += [('**Начать:** ' if j==0 else '')+note,'']
lines+=['## Вопросы аудитории','','| Вопрос | Ответ |','|---|---|','| AEG уже существует или это проект будущего? | Платформа существует. Мы показываем и имеющиеся механизмы, и целевую зрелость корпоративных слоёв. Цель ближайшего этапа — доказать воспроизводимую самостоятельную работу в этой среде. |','| Чем Registry отличается от Fabric? | Registry управляет жизненным циклом знания; Fabric выбирает и собирает контекст конкретной задачи с нужными версиями и доступом. Это рабочее определение для обсуждения. |','| Почему нельзя просто сделать RAG? | Поиск помогает найти текст. Для воспроизводимой инженерной работы нужны происхождение, версия, полномочия, связь с change, проверка актуальности и обратная связь. |','| Нужен ли A2A уже сейчас? | Его целевая роль — взаимодействие агентных систем. Первый самостоятельный сценарий можно осваивать через имеющиеся инструменты; полноценная координация и выбор протокола идут по подтверждённой потребности. |','| Есть ли точная стоимость каждого запуска? | Часть сведений зависит от самоотчёта harness и провайдера. Неизвестное показываем явно; полный корпоративный FinOps ещё не объявлен готовым. |','| Что означает отметка «есть»? | Документы и живая проекция подтверждают отдельные механизмы. Это не новый end-to-end прогон и не доказательство полноты целевого компонента. |','| Где увидеть основания статусов? | В [aeg_architecture.md](aeg_architecture.md): для каждого слоя — источник, существующая основа и недоказанная целевая часть. |','']
(ROOT/'speaker_notes.md').write_text('\n'.join(lines))
print(f'Created {len(TITLES)} slides, embedded HTML, SVG figures and notes.')
