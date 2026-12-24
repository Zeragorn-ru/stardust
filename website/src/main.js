const RELEASE_URL = 'https://github.com/Zeragorn-ru/stardust/releases/tag/launcher-stable';
const RELEASE_API_URL = 'https://api.github.com/repos/Zeragorn-ru/stardust/releases/tags/launcher-stable';
const RELEASE_TAG_API = 'https://api.github.com/repos/Zeragorn-ru/stardust/releases/tags/';

const html = document.documentElement;
const adminBase = (html.getAttribute('data-admin-api-url') || '').replace(/\/$/, '');
const mapUrl = html.getAttribute('data-server-map-url')?.trim() || '';

/** Иконка из спрайта в index.html: цвет наследуется через currentColor. */
function icon(id, thin = false) {
  return `<svg class="icon${thin ? ' icon--thin' : ''}" aria-hidden="true"><use href="#i-${id}" /></svg>`;
}

/** Заменяет скелетоны готовой разметкой и снимает состояние загрузки. */
function settle(target, markup) {
  target.innerHTML = markup;
  target.removeAttribute('aria-busy');
  // Класс запускает «приезд» строк (row-arrive); при reduced-motion анимация отключена в CSS.
  target.classList.add('settle-in');
}

document.documentElement.classList.add('js');

window.addEventListener('DOMContentLoaded', () => {
  const menu = document.querySelector('.menu-button');
  const nav = document.querySelector('nav');
  const closeMenu = () => {
    nav?.classList.remove('open');
    menu?.setAttribute('aria-expanded', 'false');
    menu?.setAttribute('aria-label', 'Открыть меню');
  };
  menu?.addEventListener('click', () => {
    const open = nav.classList.toggle('open');
    menu.setAttribute('aria-expanded', String(open));
    menu.setAttribute('aria-label', open ? 'Закрыть меню' : 'Открыть меню');
  });
  document.addEventListener('keydown', (event) => { if (event.key === 'Escape') closeMenu(); });
  document.querySelectorAll('nav a, .site-header a[href^="#"], footer a[href^="#"], .hero a[href^="#"]').forEach((link) => link.addEventListener('click', closeMenu));
  document.querySelectorAll('[data-map-link]').forEach((link) => { if (mapUrl) link.href = mapUrl; });
  initHeaderState();
  initReveal();
  initCardGlow();
  initBoardTabs();
  initDust();
  initSkin();
  applyReleaseLinks();
  initServerStatus();
  hydrateBuild();
  if (location.pathname.startsWith('/guides/') && location.pathname !== '/guides/') renderGuideDetail(decodeURIComponent(location.pathname.slice('/guides/'.length)));
  else loadGuides();
  loadLeaderboards();
  // Клик по числу в лидерборде «Сверхвызовы» → модалка со списком выполненных.
  // Делегируем: строки лидерборда рисуются динамически.
  document.addEventListener('click', (event) => {
    const button = event.target.closest('[data-sc-user]');
    if (button) openSuperChallenges(button.dataset.scUser);
  });
});

const reducedMotion = () => window.matchMedia('(prefers-reduced-motion: reduce)').matches;

/** Шапка получает рамку поярче, когда страница уехала вверх. */
function initHeaderState() {
  const header = document.querySelector('.site-header');
  if (!header) return;
  const update = () => header.classList.toggle('scrolled', window.scrollY > 12);
  update();
  window.addEventListener('scroll', update, { passive: true });
}

/** Плавное появление блоков при прокрутке; без IntersectionObserver всё просто видно. */
function initReveal() {
  const items = document.querySelectorAll('[data-reveal]');
  if (!('IntersectionObserver' in window)) { items.forEach((item) => item.classList.add('in')); return; }
  const observer = new IntersectionObserver((entries) => {
    entries.forEach((entry) => {
      if (!entry.isIntersecting) return;
      entry.target.classList.add('in');
      observer.unobserve(entry.target);
    });
  }, { threshold: 0.12, rootMargin: '0px 0px -6% 0px' });
  items.forEach((item) => observer.observe(item));
}

/** Световое пятно карточки следует за курсором (делегирование: гайды приходят позже). */
function initCardGlow() {
  document.addEventListener('pointermove', (event) => {
    const card = event.target instanceof Element ? event.target.closest('.card, .guide-card') : null;
    if (!card) return;
    const rect = card.getBoundingClientRect();
    card.style.setProperty('--mx', `${event.clientX - rect.left}px`);
    card.style.setProperty('--my', `${event.clientY - rect.top}px`);
  }, { passive: true });
}

/** Вкладки рейтинга: клик и стрелки, как в WAI-ARIA tabs. */
function initBoardTabs() {
  const tabs = [...document.querySelectorAll('[data-tab]')];
  if (!tabs.length) return;
  const select = (tab, focus = false) => {
    tabs.forEach((item) => {
      const active = item === tab;
      item.setAttribute('aria-selected', String(active));
      item.tabIndex = active ? 0 : -1;
      const panel = document.querySelector(`[data-panel="${item.dataset.tab}"]`);
      if (panel) panel.hidden = !active;
    });
    if (focus) tab.focus();
  };
  tabs.forEach((tab, index) => {
    tab.addEventListener('click', () => select(tab));
    tab.addEventListener('keydown', (event) => {
      const keys = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: tabs.length - 1 };
      if (!(event.key in keys)) return;
      event.preventDefault();
      select(tabs[(keys[event.key] + tabs.length) % tabs.length], true);
    });
  });
}

/** Звёздная пыль на фоне: параллакс от курсора и прокрутки, пауза в фоновой вкладке. */
function initDust() {
  const canvas = document.querySelector('[data-dust]');
  const ctx = canvas?.getContext('2d');
  if (!canvas || !ctx) return;
  const palette = ['172,163,227', '129,140,192', '236,235,250', '255,231,163'];
  let width = 0;
  let height = 0;
  let particles = [];
  let targetX = 0;
  let targetY = 0;
  let pointerX = 0;
  let pointerY = 0;
  let frame = 0;

  const build = () => {
    const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
    width = window.innerWidth;
    height = window.innerHeight;
    canvas.width = Math.round(width * dpr);
    canvas.height = Math.round(height * dpr);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    const count = Math.round(Math.min(120, (width * height) / 13000));
    particles = Array.from({ length: count }, () => {
      const depth = 0.25 + Math.random() * 0.75;
      return {
        x: Math.random() * width,
        y: Math.random() * height,
        depth,
        radius: (0.5 + Math.random() * 1.5) * depth,
        vx: (Math.random() - 0.5) * 0.1 * depth,
        vy: -(0.04 + Math.random() * 0.16) * depth,
        phase: Math.random() * Math.PI * 2,
        speed: 0.006 + Math.random() * 0.02,
        color: palette[Math.random() < 0.14 ? 3 : Math.floor(Math.random() * 3)],
      };
    });
  };

  const draw = (animate) => {
    ctx.clearRect(0, 0, width, height);
    pointerX += (targetX - pointerX) * 0.05;
    pointerY += (targetY - pointerY) * 0.05;
    const scroll = window.scrollY;
    for (const p of particles) {
      if (animate) {
        p.x += p.vx;
        p.y += p.vy;
        p.phase += p.speed;
      }
      const x = (((p.x + pointerX * 46 * p.depth) % width) + width) % width;
      const y = (((p.y - scroll * 0.07 * p.depth + pointerY * 46 * p.depth) % height) + height) % height;
      const alpha = (0.2 + 0.8 * (0.5 + 0.5 * Math.sin(p.phase))) * p.depth;
      ctx.fillStyle = `rgba(${p.color},${alpha.toFixed(3)})`;
      ctx.beginPath();
      ctx.arc(x, y, p.radius, 0, Math.PI * 2);
      ctx.fill();
    }
  };

  const loop = () => { draw(true); frame = requestAnimationFrame(loop); };
  const start = () => { if (!frame && !reducedMotion()) frame = requestAnimationFrame(loop); };
  const stop = () => { cancelAnimationFrame(frame); frame = 0; };

  build();
  draw(false);
  window.addEventListener('resize', () => { build(); draw(false); });
  document.addEventListener('visibilitychange', () => (document.hidden ? stop() : start()));
  window.addEventListener('pointermove', (event) => {
    targetX = event.clientX / width - 0.5;
    targetY = event.clientY / height - 0.5;
  }, { passive: true });
  start();
}

/** 3D-скин в hero. Тяжёлую библиотеку грузим после первой отрисовки; без WebGL остаётся статичная голова.
 *  Витрина: если среди игроков есть согласные (site_showcase), показываем скин случайного из них и ник над ним. */
function initSkin() {
  const host = document.querySelector('[data-skin]');
  if (!host) return;
  const mount = async () => {
    const nameTag = document.createElement('span');
    nameTag.className = 'skin-name';
    nameTag.hidden = true;
    host.prepend(nameTag);
    // Один запрос: бэкенд сам выбирает случайного согласного игрока и отдаёт
    // ник, скин (data-URL — CSP разрешает img-src data:), модель и плащ одним
    // JSON'ом, так что ник гарантированно тот же, что и скин. no-store —
    // на каждый заход страницы новый случайный игрок.
    const showcase = await fetchJson(`${adminBase}/public/site-showcase`).catch(() => null);
    const skinUrl = showcase?.skin || '/steve.png';
    const model = showcase?.model === 'slim' ? 'slim' : showcase?.model === 'classic' ? 'default' : undefined;
    const capeUrl = showcase?.cape || undefined;
    if (showcase?.username) {
      nameTag.textContent = showcase.username;
      nameTag.hidden = false;
      // Запасная голова Steve при витрине неуместна.
      host.classList.add('showcase');
    }
    try {
      const { SkinViewer, IdleAnimation } = await import('skinview3d');
      const canvas = document.createElement('canvas');
      host.appendChild(canvas);
      const viewer = new SkinViewer({
        canvas,
        width: host.clientWidth || 300,
        height: host.clientHeight || 400,
        skin: skinUrl,
        model,
        cape: capeUrl,
        pixelRatio: Math.min(window.devicePixelRatio || 1, 2),
        zoom: 0.78,
      });
      viewer.animation = new IdleAnimation();
      viewer.controls.enableZoom = false;
      viewer.controls.enablePan = false;
      viewer.autoRotate = !reducedMotion();
      viewer.autoRotateSpeed = 1.1;
      host.classList.add('ready');
      new ResizeObserver(() => {
        if (host.clientWidth && host.clientHeight) viewer.setSize(host.clientWidth, host.clientHeight);
      }).observe(host);
      // Скин за пределами экрана не рендерим.
      new IntersectionObserver(([entry]) => { viewer.renderPaused = !entry.isIntersecting; }).observe(host);
    } catch {
      /* WebGL недоступен или чанк не загрузился — остаётся запасная голова */
    }
  };
  const defer = window.requestIdleCallback || ((callback) => window.setTimeout(callback, 250));
  defer(mount);
}

const RELEASE_CACHE_KEY = 'stardust:stable-release';
const RELEASE_CACHE_TTL_MS = 5 * 60 * 1000;

async function applyReleaseLinks() {
  const links = [...document.querySelectorAll('[data-platform]')];
  links.forEach((link) => { link.href = RELEASE_URL; });
  const platform = detectPlatform();
  const active = links.find((link) => link.dataset.platform === platform);
  active?.classList.add('active');
  const primary = document.querySelector('[data-primary-download]');
  if (primary && active) primary.href = active.href;
  try {
    const release = readReleaseCache() || await loadReleaseMetadata();
    const urls = release.urls;
    links.forEach((link) => { link.href = urls[link.dataset.platform] || release.htmlUrl; });
    if (primary && active && urls[active.dataset.platform]) primary.href = urls[active.dataset.platform];
    const status = document.querySelector('[data-release-status]');
    if (status) status.textContent = `Стабильная версия ${release.tagName} · установщики из GitHub.`;
  } catch {
    const status = document.querySelector('[data-release-status]');
    if (status) status.textContent = 'Не удалось определить стабильную версию — откроется страница канала stable.';
  }
}

async function loadReleaseMetadata() {
  try {
    // CI вкладывает проверенный снимок в сборку; локальный dev без него использует API.
    const local = await fetchJson('/release-metadata.json');
    validateReleaseMetadata(local);
    const result = {
      cachedAt: Date.now(),
      tagName: local.tag,
      htmlUrl: local.releaseUrl,
      urls: local.assets,
    };
    writeReleaseCache(result);
    return result;
  } catch {
    // Старые деплои и локальный dev без generated asset используют GitHub API.
    const alias = await fetchJson(RELEASE_API_URL);
    const metadataAsset = alias.assets?.find((asset) => asset.name === 'latest.json');
    if (!metadataAsset?.url?.startsWith('https://api.github.com/repos/Zeragorn-ru/stardust/releases/assets/')) throw new Error('Нет метаданных stable');
    const response = await fetch(metadataAsset.url, { headers: { Accept: 'application/octet-stream' } });
    if (!response.ok) throw new Error('Метаданные stable недоступны');
    const metadata = await response.json();
    const version = String(metadata.version || '').replace(/^v/, '');
    if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Некорректная версия stable');
    const release = await fetchJson(`${RELEASE_TAG_API}v${version}`);
    if (release.tag_name !== `v${version}` || release.draft) throw new Error('Некорректный релиз stable');
    const assets = Array.isArray(release.assets) ? release.assets : [];
    const result = {
      cachedAt: Date.now(),
      tagName: release.tag_name,
      htmlUrl: release.html_url,
      urls: {
        windows: findAsset(assets, /\.(exe|msi)$/i),
        macos: findAsset(assets, /\.dmg$/i),
        linux: findAsset(assets, /\.(AppImage|deb|rpm)$/i),
      },
    };
    writeReleaseCache(result);
    return result;
  }
}

function writeReleaseCache(result) {
  try { sessionStorage.setItem(RELEASE_CACHE_KEY, JSON.stringify(result)); } catch { /* storage недоступен */ }
}

function readReleaseCache() {
  try {
    const cached = JSON.parse(sessionStorage.getItem(RELEASE_CACHE_KEY) || 'null');
    if (cached?.cachedAt && Date.now() - cached.cachedAt < RELEASE_CACHE_TTL_MS && cached.tagName && cached.htmlUrl && cached.urls) return cached;
  } catch { /* storage недоступен или содержит повреждённые данные */ }
  return null;
}

function validateReleaseMetadata(metadata) {
  if (!/^\d+\.\d+\.\d+$/.test(String(metadata?.version || '')) || metadata.tag !== `v${metadata.version}` || !metadata.releaseUrl) {
    throw new Error('Некорректные локальные метаданные stable');
  }
  if (!metadata.assets || typeof metadata.assets !== 'object') throw new Error('Нет установщиков stable');
}
function findAsset(assets, pattern) {
  return assets.find((asset) => pattern.test(asset.name || '') && !/bootstrap|sha256/i.test(asset.name || ''))?.browser_download_url || '';
}

function detectPlatform() {
  const value = `${navigator.userAgent} ${navigator.platform}`.toLowerCase();
  if (/android|iphone|ipad|ipod|mobile/.test(value) || (value.includes('mac') && navigator.maxTouchPoints > 1)) return '';
  if (value.includes('win')) return 'windows';
  if (value.includes('mac')) return 'macos';
  if (value.includes('linux')) return 'linux';
  return '';
}

function initServerStatus() {
  let pending = false;
  let lastStatus = null;
  const refresh = async () => {
    if (document.hidden || pending) return;
    pending = true;
    try {
      lastStatus = await fetchJson(`${adminBase}/public/server-status`);
      renderServerStatus(lastStatus);
    } catch {
      // Сбой опроса не должен снимать уже показанные техработы.
      if (lastStatus?.maintenance?.enabled !== true) renderServerStatus(null);
    } finally {
      pending = false;
    }
  };
  void refresh();
  window.setInterval(refresh, 30_000);
  document.addEventListener('visibilitychange', refresh);
}

function renderServerStatus(state) {
  const maintenance = state?.maintenance?.enabled === true;
  const online = !maintenance && state?.online === true;
  const label = document.querySelector('[data-health-label]');
  const healthSummary = document.querySelector('[data-health-summary]');
  const count = document.querySelector('[data-server-players]');
  const playersLabel = document.querySelector('[data-players-label]');
  const maintenanceLabel = document.querySelector('[data-maintenance-label]');
  const comment = document.querySelector('[data-maintenance-comment]');
  const button = document.querySelector('[data-players-modal]');
  const players = online && Array.isArray(state.players) ? state.players : [];

  for (const dot of document.querySelectorAll('[data-health-dot]')) {
    dot.classList.toggle('offline', !online && !maintenance);
    dot.classList.toggle('maintenance', maintenance);
  }
  // Не дублируем сообщение о техработах над заголовком: оно в пилюле онлайна.
  if (healthSummary) healthSummary.classList.toggle('eyebrow--inactive', maintenance);
  if (label) label.textContent = online
    ? 'Сервер доступен'
    : state ? 'Сервер недоступен' : 'Статус временно недоступен';
  if (count) {
    count.textContent = online ? String(state.onlineCount) : '—';
    count.hidden = maintenance;
  }
  if (playersLabel) playersLabel.hidden = maintenance;
  if (maintenanceLabel) maintenanceLabel.hidden = !maintenance;
  if (comment) {
    const text = maintenance && typeof state.maintenance.comment === 'string' ? state.maintenance.comment : '';
    comment.textContent = text;
    comment.hidden = !text.trim();
  }
  if (button) {
    button.hidden = players.length === 0;
    button.onclick = button.hidden ? null : () => openPlayersModal(players, state.onlineCount);
  }
  if (maintenance) document.querySelector('.players-overlay:not(.sc-overlay) .players-modal__close')?.click();
}

// Манифест описывает сборку, а не живость сервера: загружаем его один раз.
async function hydrateBuild() {
  try {
    const data = await fetchJson(`${adminBase}/manifest`);
    const summary = document.querySelector('[data-build-summary]');
    const minecraft = data.loader?.minecraft;
    if (summary) summary.textContent = minecraft ? `Minecraft ${minecraft} · сборка ${data.version || data.name || 'актуальна'}` : `${data.name || 'StarDust'} · ${data.version || 'актуальна'}`;
    renderBuildPanel(data);
  } catch {
    renderBuildPanelFallback();
  }
}

function openPlayersModal(players, onlineCount) {
  // Оверлей уже открыт — повторный клик не создаёт второй модалки.
  if (document.querySelector('.players-overlay')) return;
  const overlay = document.createElement('div');
  overlay.className = 'players-overlay';
  overlay.setAttribute('role', 'presentation');
  const avatar = (name) => `<img src="${adminBase}/public/avatars/${encodeURIComponent(name)}" alt="" loading="lazy" width="32" height="32">`;
  overlay.innerHTML = `
    <div class="players-modal" role="dialog" aria-modal="true" aria-label="Игроки онлайн">
      <header class="players-modal__header">
        <h2>Сейчас в игре</h2>
        <span class="players-modal__count">${onlineCount} онлайн</span>
        <button class="players-modal__close" type="button" aria-label="Закрыть">✕</button>
      </header>
      <div class="players-modal__body">
        ${players.map((name) => `<div class="players-modal__row">${avatar(name)}<strong>${escapeHtml(name)}</strong></div>`).join('')}
      </div>
    </div>`;
  const close = () => {
    // Анимация выхода: классы --closing, потом удаление из DOM.
    if (overlay.classList.contains('players-overlay--closing')) return;
    overlay.classList.add('players-overlay--closing');
    overlay.querySelector('.players-modal').classList.add('players-modal--closing');
    window.setTimeout(() => overlay.remove(), 180);
    window.removeEventListener('keydown', onKey, true);
  };
  const onKey = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };
  overlay.addEventListener('click', (e) => {
    // Прямой клик по подложке (не по модалке) закрывает.
    if (e.target === overlay) close();
  });
  overlay.querySelector('.players-modal__close').addEventListener('click', close);
  window.addEventListener('keydown', onKey, true);
  document.body.appendChild(overlay);
}

/** Модалка «Сверхвызовы игрока»: список выполненных вызовов с названиями
 *  и описаниями из каталога мода (бэкенд `/public/super-challenges`).
 *  Оболочка — та же, что у модалки онлайна (players-overlay/players-modal);
 *  строки списка — без рамок, название красным, описание обычным текстом. */
function openSuperChallenges(username) {
  if (!username || document.querySelector('.sc-overlay')) return;
  const overlay = document.createElement('div');
  overlay.className = 'players-overlay sc-overlay';
  overlay.setAttribute('role', 'presentation');
  overlay.innerHTML = `
    <div class="players-modal" role="dialog" aria-modal="true" aria-label="Сверхвызовы игрока ${escapeHtml(username)}">
      <header class="players-modal__header">
        <h2>Сверхвызовы</h2>
        <span class="players-modal__count">${escapeHtml(username)}</span>
        <button class="players-modal__close" type="button" aria-label="Закрыть">✕</button>
      </header>
      <div class="players-modal__body" data-sc-body><p class="muted">Загрузка…</p></div>
    </div>`;
  const close = () => {
    if (overlay.classList.contains('players-overlay--closing')) return;
    overlay.classList.add('players-overlay--closing');
    overlay.querySelector('.players-modal').classList.add('players-modal--closing');
    window.setTimeout(() => overlay.remove(), 180);
    window.removeEventListener('keydown', onKey, true);
  };
  const onKey = (e) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };
  overlay.addEventListener('click', (e) => {
    if (e.target === overlay) close();
  });
  overlay.querySelector('.players-modal__close').addEventListener('click', close);
  window.addEventListener('keydown', onKey, true);
  document.body.appendChild(overlay);

  fetchJson(`${adminBase}/public/super-challenges/${encodeURIComponent(username)}`)
    .then((data) => {
      const body = overlay.querySelector('[data-sc-body]');
      if (!body || !overlay.isConnected) return;
      const completed = Array.isArray(data?.completed) ? data.completed : [];
      if (!completed.length) {
        body.innerHTML = '<p class="muted">Пока нет выполненных сверхвызовов.</p>';
        return;
      }
      body.innerHTML = completed.map((item) => {
        const description = item.description
          ? `<span class="sc-row__desc">${escapeHtml(item.description)}</span>`
          : '';
        return `<div class="sc-row"><span class="sc-row__title">${escapeHtml(item.title || item.id || '—')}</span>${description}</div>`;
      }).join('');
    })
    .catch(() => {
      const body = overlay.querySelector('[data-sc-body]');
      if (body && overlay.isConnected) body.innerHTML = '<p class="muted">Не удалось загрузить список.</p>';
    });
}

/** Состав сборки: плитки из живого манифеста (/admin/manifest) и чипы возле скина. */
function renderBuildPanel(manifest) {
  const name = document.querySelector('[data-build-name]');
  const tag = document.querySelector('[data-build-tag]');
  const rows = document.querySelector('[data-build-rows]');
  if (name && manifest.name) name.textContent = manifest.name;
  if (tag && manifest.version) tag.textContent = manifest.version;
  const files = Array.isArray(manifest.files) ? manifest.files : [];
  const mods = files.filter((file) => file.kind === 'mod').length;
  const optionalMods = files.filter((file) => file.kind === 'mod' && file.optional).length;
  const bytes = files.reduce((sum, file) => sum + (Number(file.size) || 0), 0);
  const loaderKind = manifest.loader?.kind ? formatLoaderKind(manifest.loader.kind) : '';
  const loaderVersion = manifest.loader?.version || '';
  const loaderText = loaderKind ? `${loaderKind}${loaderVersion ? ` ${loaderVersion}` : ''}` : '';
  const minecraft = manifest.loader?.minecraft || '';
  const profiles = Array.isArray(manifest.modProfiles) ? manifest.modProfiles : [];
  setChip('minecraft', minecraft ? `Minecraft ${minecraft}` : '');
  setChip('loader', loaderText);
  setChip('mods', mods ? `${mods} ${pluralize(mods, ['мод', 'мода', 'модов'])}` : '');
  if (!rows) return;
  const entries = [
    ['Minecraft', minecraft || '—', ''],
    ['Загрузчик', loaderText || '—', ''],
    ['Модов в сборке', String(mods), optionalMods ? `${optionalMods} на выбор` : ''],
    ['Всего файлов', String(files.length), formatBytes(bytes)],
  ];
  if (profiles.length) entries.push(['Профили модов', profiles.map((profile) => profile.name).filter(Boolean).join(' / ') || '—', '']);
  settle(rows, entries.map(([key, value, note]) => `<div class="build-row"><dt>${escapeHtml(key)}</dt><dd>${escapeHtml(value)}${note ? `<small>${escapeHtml(note)}</small>` : ''}</dd></div>`).join(''));
}

/** Чип возле скина: пока данных нет — скрыт, чтобы не показывать пустые плашки. */
function setChip(kind, text) {
  const chip = document.querySelector(`[data-chip="${kind}"]`);
  if (!chip) return;
  chip.textContent = text;
  chip.hidden = !text;
}

function pluralize(count, forms) {
  const mod10 = count % 10;
  const mod100 = count % 100;
  if (mod10 === 1 && mod100 !== 11) return forms[0];
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) return forms[1];
  return forms[2];
}

/** Манифест недоступен: вместо вечных скелетонов показываем, что состав подтянет лаунчер. */
function renderBuildPanelFallback() {
  const rows = document.querySelector('[data-build-rows]');
  const tag = document.querySelector('[data-build-tag]');
  if (tag) tag.textContent = 'актуальна в лаунчере';
  if (!rows) return;
  settle(rows, '<div class="build-row"><dt>Состав</dt><dd>Проверит лаунчер</dd></div><div class="build-row"><dt>Обновление</dt><dd>При следующем запуске</dd></div>');
}

function formatLoaderKind(kind) {
  const names = { vanilla: 'Vanilla', fabric: 'Fabric', quilt: 'Quilt', forge: 'Forge', neoforge: 'NeoForge' };
  return names[String(kind).toLowerCase()] || String(kind);
}

function formatBytes(bytes) {
  if (!bytes) return '0 Б';
  const units = ['Б', 'КБ', 'МБ', 'ГБ'];
  const power = Math.min(units.length - 1, Math.floor(Math.log(bytes) / Math.log(1024)));
  const value = bytes / 1024 ** power;
  return `${value.toLocaleString('ru-RU', { maximumFractionDigits: power === 0 ? 0 : 1 })} ${units[power]}`;
}

async function loadGuides() {
  const target = document.querySelector('[data-guides]');
  if (!target || !adminBase) return;
  try {
    const guides = await fetchJson(`${adminBase}/public/guides`);
    if (!guides.length) { settle(target, '<p class="muted grid-note">Гайды скоро появятся.</p>'); return; }
    settle(target, guides.slice(0, 6).map((guide, index) => `<a class="guide-card${index === 0 ? ' guide-card--lead' : ''}" href="/guides/${encodeURIComponent(guide.slug)}"><span>${escapeHtml(guide.category)}</span><h3>${escapeHtml(guide.title)}</h3><p>${escapeHtml(guide.excerpt || '')}</p><small>Читать гайд ${icon('arrow-out')}</small></a>`).join(''));
  } catch { settle(target, '<p class="muted grid-note">Не удалось загрузить гайды. Попробуй обновить страницу.</p>'); }
}

async function loadLeaderboards() {
  const targets = [...document.querySelectorAll('[data-leaderboard]')];
  if (!targets.length || !adminBase) return;
  try {
    const data = await fetchJson(`${adminBase}/public/leaderboards`);
    targets.forEach((target) => {
      const category = target.dataset.leaderboard;
      const rows = data[category] || [];
      if (!rows.length) { settle(target, '<p class="muted">Пока недостаточно данных.</p>'); return; }
      const max = Math.max(...rows.map((entry) => Number(entry.value) || 0), 1);
      settle(target, rows.map((entry, index) => {
        const name = String(entry.username ?? '');
        const share = Math.max(0.04, (Number(entry.value) || 0) / max);
        const top = index < 3 ? ` leaderboard-row--top leaderboard-row--top-${index + 1}` : '';
        const avatar = name
          ? `<img class="leaderboard-avatar" src="${adminBase}/public/avatars/${encodeURIComponent(name)}" alt="" loading="lazy" width="38" height="38">`
          : '<span class="leaderboard-avatar" aria-hidden="true">?</span>';
        // «Сверхвызовы» — кликабельны: открывают модалку со списком выполненных
        // вызовов (названия/описания/цвета отдаёт бэкенд из каталога мода).
        const value = category === 'completedSuperChallenges' && name
          ? `<button type="button" class="leaderboard-value leaderboard-value--button" data-sc-user="${escapeHtml(name)}" title="Показать выполненные сверхвызовы">${formatLeaderboardValue(category, entry.value)}</button>`
          : `<span class="leaderboard-value">${formatLeaderboardValue(category, entry.value)}</span>`;
        return `<div class="leaderboard-row${top}" style="--w:${share.toFixed(3)}"><span class="leaderboard-rank">${escapeHtml(entry.rank ?? index + 1)}</span>${avatar}<strong>${escapeHtml(name)}</strong>${value}</div>`;
      }).join(''));
    });
  } catch { targets.forEach((target) => { settle(target, '<p class="muted">Лидерборд пока недоступен.</p>'); }); }
}

function formatLeaderboardValue(category, value) {
  const amount = Number(value || 0);
  if (category === 'playtime') return `${Math.floor(amount / 3600)} ч`;
  if (category === 'timeSinceDeath') {
    if (amount < 60) return `${amount} с`;
    const hours = Math.floor(amount / 3600);
    const minutes = Math.floor(amount / 60) % 60;
    return hours ? `${hours} ч ${minutes} мин` : `${minutes} мин`;
  }
  if (category === 'experienceLevel') return `${amount.toLocaleString('ru-RU')} ур.`;
  if (category === 'mobKills' || category === 'completedSuperChallenges') return amount.toLocaleString('ru-RU');
  if (category === 'blocksMined') return `${amount.toLocaleString('ru-RU')} шт.`;
  if (category === 'distance') return `${Math.floor(amount / 100)} м`;
  return `${amount.toLocaleString('ru-RU')} раз`;
}

async function renderGuideDetail(slug) {
  const main = document.querySelector('main');
  if (!main || !adminBase) return;
  try {
    const guide = await fetchJson(`${adminBase}/public/guides/${encodeURIComponent(slug)}`);
    const author = guide.authorName || guide.author_name || 'Команда StarDust';
    main.innerHTML = `<section class="guide-detail container"><a class="back-link" href="/#guides">${icon('arrow-left', true)} Все гайды</a><p class="kicker">${escapeHtml(guide.category)}</p><h1>${escapeHtml(guide.title)}</h1><p class="guide-detail__excerpt">${escapeHtml(guide.excerpt || '')}</p><div class="guide-meta">${escapeHtml(author)} · обновлено ${formatDate(guide.updatedAt || guide.updated_at)}</div><article class="guide-content">${renderMarkdown(guide.markdown)}</article></section>`;
  } catch {
    main.innerHTML = `<section class="guide-detail container"><a class="back-link" href="/#guides">${icon('arrow-left', true)} Все гайды</a><h1>Гайд не найден</h1><p class="muted">Проверь ссылку или вернись к списку гайдов.</p></section>`;
  }
}

/** Инлайн-разметка поверх уже экранированного текста: код, жирный, ссылки только http(s). */
function inlineMarkdown(text) {
  return text
    .replace(/`([^`\n]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>')
    .replace(/\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)/g, '<a href="$2" target="_blank" rel="noopener">$1</a>');
}

function renderMarkdown(markdown) {
  return escapeHtml(markdown).split(/\n{2,}/).map((block) => {
    if (/^### /.test(block)) return `<h3>${inlineMarkdown(block.slice(4))}</h3>`;
    if (/^## /.test(block)) return `<h2>${inlineMarkdown(block.slice(3))}</h2>`;
    if (/^# /.test(block)) return `<h2>${inlineMarkdown(block.slice(2))}</h2>`;
    if (/^(?:- |\* )/m.test(block)) return `<ul>${block.split('\n').map((line) => `<li>${inlineMarkdown(line.replace(/^(?:- |\* )/, ''))}</li>`).join('')}</ul>`;
    return `<p>${inlineMarkdown(block).replace(/\n/g, '<br />')}</p>`;
  }).join('');
}

function formatDate(value) { const date = new Date(value); return Number.isNaN(date.getTime()) ? value : date.toLocaleDateString('ru-RU', { day: 'numeric', month: 'long', year: 'numeric' }); }
function escapeHtml(value) { return String(value).replace(/[&<>'"]/g, (char) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', "'": '&#39;', '"': '&quot;' }[char])); }
async function fetchJson(url) { const response = await fetch(url, { headers: { Accept: 'application/json' } }); if (!response.ok) throw new Error(`Request failed: ${response.status}`); return response.json(); }
