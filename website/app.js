/* Atlantis Landing Page — GSAP Motion, Pack Switcher & Reactive Cursor */

const PACKS = {
  'fuji-dawn': {
    name: 'Fuji Dawn',
    tier: 'PRO · $5',
    tagline: 'Soft-cornered sculpted dusk glass with nested inner lenses and classic crystal clock.',
    img: 'media/fuji-dawn.jpg',
    isLite: false,
    style: '2.0 (Liquid Glass)',
    layout: 'unified · soft (20px)',
    sub: 'glass · cc: classic',
    dock: 'floating · color',
    edge: 'bottom · pill bar',
    hero: 'classic (-24px)',
    platforms: 'linux · windows',
    cmd: 'atlantis pack apply fuji-dawn',
  },
  'daybreak-glass': {
    name: 'Daybreak Glass',
    tier: 'PRO · $5',
    tagline: 'Editorial left-aligned poster clock, pill glass silhouette, and media-first controls.',
    img: 'media/daybreak-glass.jpg',
    isLite: false,
    style: '2.0 (Liquid Glass)',
    layout: 'unified · pill (28px)',
    sub: 'flat · cc: media_first',
    dock: 'floating · color',
    edge: 'top · pill bar',
    hero: 'editorial (+12px)',
    platforms: 'linux · windows',
    cmd: 'atlantis pack apply daybreak-glass',
  },
  'obsidian-ember': {
    name: 'Obsidian Ember',
    tier: 'PRO · $5',
    tagline: 'Fragmented sharp-edged crystal cards, stacked HH/MM tower clock, and media-first controls.',
    img: 'media/obsidian-ember.jpg',
    isLite: false,
    style: '2.0 (Liquid Glass)',
    layout: 'fragmented · sharp (10px)',
    sub: 'glass · cc: media_first',
    dock: 'floating · color',
    edge: 'middle · pill bar',
    hero: 'stacked tower (0px)',
    platforms: 'linux · windows',
    cmd: 'atlantis pack apply obsidian-ember',
  },
  'minimal-lite': {
    name: 'Minimal Lite',
    tier: 'FREE · OPEN CORE',
    tagline: 'Single floating Dynamic Island with live clock, workspaces, battery & bell — zero extra bars.',
    img: 'media/daybreak-glass.jpg',
    isLite: true,
    style: '0.0 (Opaque Solid)',
    layout: 'single island · pill',
    sub: 'show_clock: true · zero clutter',
    dock: 'hidden',
    edge: 'island only',
    hero: 'off',
    platforms: 'linux · windows',
    cmd: 'atlantis pack apply minimal-lite',
  },
  'slate-bar': {
    name: 'Slate Bar',
    tier: 'PRO · $5',
    tagline: 'Flush full-width Waybar-style top strip, sharp 6px geometry, and compact controls.',
    img: 'media/obsidian-ember.jpg',
    isLite: false,
    style: '1.0 (Frosted Slate)',
    layout: 'unified · 6px radius',
    sub: 'flat · cc: 3-row compact',
    dock: 'auto_hide · mono',
    edge: 'top · full topbar',
    hero: 'editorial (0px)',
    platforms: 'linux · windows',
    cmd: 'atlantis pack apply slate-bar',
  },
  'zen-aurora': {
    name: 'Zen Aurora',
    tier: 'PRO · $5',
    tagline: 'Calm frosted glass with live-clock island, stacked HH/MM tower, and 2-row controls.',
    img: 'media/daybreak-glass.jpg',
    isLite: false,
    style: '2.0 (Liquid Glass)',
    layout: 'unified · 26px radius',
    sub: 'flat · cc: sliders + toggles',
    dock: 'floating · glass',
    edge: 'clock pill · cal hub',
    hero: 'stacked tower (-16px)',
    platforms: 'linux · windows',
    cmd: 'atlantis pack apply zen-aurora',
  },
};

document.addEventListener('DOMContentLoaded', () => {
  if (window.lucide) window.lucide.createIcons();

  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  const navWrap = document.getElementById('navWrap');
  window.addEventListener('scroll', () => {
    navWrap.classList.toggle('scrolled', window.scrollY > 40);
  }, { passive: true });

  // ── Reactive Cursor Ring ──
  const ring = document.getElementById('cursorRing');
  if (ring && window.matchMedia('(hover: hover) and (pointer: fine)').matches) {
    let mx = -100, my = -100, rx = -100, ry = -100;
    window.addEventListener('mousemove', (e) => {
      mx = e.clientX;
      my = e.clientY;
      ring.style.opacity = '1';
    }, { passive: true });
    document.addEventListener('mouseleave', () => { ring.style.opacity = '0'; });

    const tickCursor = () => {
      rx += (mx - rx) * 0.16;
      ry += (my - ry) * 0.16;
      ring.style.transform = `translate(${rx}px, ${ry}px) translate(-50%, -50%)`;
      requestAnimationFrame(tickCursor);
    };
    tickCursor();

    document.querySelectorAll('[data-cursor="expand"], a, button').forEach((el) => {
      el.addEventListener('mouseenter', () => ring.classList.add('active'));
      el.addEventListener('mouseleave', () => ring.classList.remove('active'));
    });
  }

  // ── Magnetic Buttons ──
  if (!reduceMotion && window.matchMedia('(hover: hover)').matches) {
    document.querySelectorAll('.magnetic').forEach((btn) => {
      btn.addEventListener('mousemove', (e) => {
        const r = btn.getBoundingClientRect();
        const x = (e.clientX - r.left - r.width / 2) * 0.14;
        const y = (e.clientY - r.top - r.height / 2) * 0.18;
        btn.style.transform = `translate(${x}px, ${y}px)`;
      });
      btn.addEventListener('mouseleave', () => { btn.style.transform = ''; });
    });
  }

  // ── Hero 3D Perspective Portal ──
  const portalWrap = document.getElementById('portalWrap');
  const portalFrame = document.getElementById('portalFrame');
  const portalSheen = document.getElementById('portalSheen');
  if (portalWrap && portalFrame && !reduceMotion && window.matchMedia('(hover: hover)').matches) {
    portalWrap.addEventListener('mousemove', (e) => {
      const r = portalWrap.getBoundingClientRect();
      const nx = (e.clientX - r.left) / r.width - 0.5;
      const ny = (e.clientY - r.top) / r.height - 0.5;
      portalFrame.style.transform = `rotateY(${nx * 6}deg) rotateX(${-ny * 5}deg)`;
      if (portalSheen) {
        const px = (nx + 0.5) * 100;
        const py = (ny + 0.5) * 100;
        portalSheen.style.background = `radial-gradient(520px circle at ${px}% ${py}%, rgba(252,248,240,0.28), transparent 60%)`;
      }
    });
    portalWrap.addEventListener('mouseleave', () => {
      portalFrame.style.transform = '';
    });
  }

  // ── Interactive Pack Switcher ──
  const tabs = document.querySelectorAll('.pack-tab');
  const packImg = document.getElementById('packImg');
  const imgShell = packImg ? packImg.closest('.pack-image-shell') : null;
  const fields = {
    name: document.getElementById('packName'),
    tier: document.getElementById('packTier'),
    tagline: document.getElementById('packTagline'),
    style: document.getElementById('specStyle'),
    layout: document.getElementById('specLayout'),
    sub: document.getElementById('specSub'),
    dock: document.getElementById('specDock'),
    edge: document.getElementById('specEdge'),
    hero: document.getElementById('specHero'),
    platforms: document.getElementById('specPlatforms'),
    cmd: document.getElementById('packCmd'),
  };

  tabs.forEach((tab) => {
    tab.addEventListener('click', () => {
      const key = tab.dataset.pack;
      const data = PACKS[key];
      if (!data) return;

      tabs.forEach((t) => {
        t.classList.remove('active');
        t.setAttribute('aria-selected', 'false');
      });
      tab.classList.add('active');
      tab.setAttribute('aria-selected', 'true');

      if (packImg) {
        packImg.style.opacity = '0.2';
        setTimeout(() => {
          packImg.src = data.img;
          packImg.style.opacity = '1';
        }, 140);
      }
      if (imgShell) imgShell.classList.toggle('is-lite', data.isLite);
      fields.name.textContent = data.name;
      fields.tier.textContent = data.tier;
      fields.tagline.textContent = data.tagline;
      fields.style.textContent = data.style;
      fields.layout.textContent = data.layout;
      fields.sub.textContent = data.sub;
      fields.dock.textContent = data.dock;
      fields.edge.textContent = data.edge;
      fields.hero.textContent = data.hero;
      fields.platforms.textContent = data.platforms;
      fields.cmd.textContent = data.cmd;
    });
  });

  // ── Copy CLI Command ──
  const copyBtn = document.getElementById('copyCmd');
  if (copyBtn) {
    copyBtn.addEventListener('click', async () => {
      try {
        await navigator.clipboard.writeText(fields.cmd.textContent.trim());
        copyBtn.innerHTML = '<i data-lucide="check"></i>';
        if (window.lucide) window.lucide.createIcons();
        setTimeout(() => {
          copyBtn.innerHTML = '<i data-lucide="copy"></i>';
          if (window.lucide) window.lucide.createIcons();
        }, 1400);
      } catch (_) {}
    });
  }

  // ── GSAP Scroll Choreography ──
  if (window.gsap && window.ScrollTrigger && !reduceMotion) {
    gsap.registerPlugin(ScrollTrigger);

    gsap.from('.hero .reveal-up', {
      y: 28,
      opacity: 0,
      duration: 0.85,
      stagger: 0.1,
      ease: 'power3.out',
    });

    gsap.from('#portalFrame', {
      y: 44,
      opacity: 0,
      scale: 0.96,
      duration: 1.0,
      delay: 0.2,
      ease: 'power3.out',
    });

    document.querySelectorAll('.float-chip').forEach((chip) => {
      const speed = parseFloat(chip.dataset.speed || '0.1');
      gsap.to(chip, {
        y: speed * 260,
        ease: 'none',
        scrollTrigger: {
          trigger: '.portal-wrap',
          start: 'top bottom',
          end: 'bottom top',
          scrub: true,
        },
      });
    });

    document.querySelectorAll('.packs-section .reveal-up, .tiers-section .reveal-up, .proof-section .reveal-up').forEach((el) => {
      gsap.from(el, {
        y: 22,
        opacity: 0.25,
        duration: 0.45,
        ease: 'power3.out',
        clearProps: 'opacity,transform',
        scrollTrigger: {
          trigger: el,
          start: 'top 94%',
          once: true,
        },
      });
    });
  }
});
