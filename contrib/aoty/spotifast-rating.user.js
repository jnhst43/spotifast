// ==UserScript==
// @name         Spotifast: rate on Album of the Year
// @namespace    https://github.com/jnhst43/spotifast
// @version      1.4.0
// @description  Opens the album Spotifast asks for, without the search in between. With a rating, shows only the album and its Rate button, the number filled in. You click Rate yourself, and the page closes.
// @match        https://www.albumoftheyear.org/album/*
// @match        https://www.albumoftheyear.org/search/*
// @run-at       document-start
// @grant        none
// ==/UserScript==

// Spotifast ends its links with #spotifast-open to show an album, and with
// #spotifast-rating=85 to rate it. Without those, this script does nothing.
// It never sends a rating by itself: the site's own buttons do, when you click
// them. Where Spotifast knows only the site's search, the script goes on to
// the album when the search leaves no doubt which one it is, and keeps the
// search out of sight until then.

(() => {
  'use strict';

  const wanted = new URLSearchParams(location.hash.slice(1));
  const rating = wanted.get('spotifast-rating') || '';
  const rated = /^\d{1,3}$/.test(rating) && Number(rating) <= 100;
  if (!rated && !wanted.has('spotifast-open')) return;
  const score = String(Number(rating));

  const german = (navigator.language || '').toLowerCase().startsWith('de');
  const words = german
    ? {
        check: 'Prüfe die Zahl und klick auf den Knopf.',
        change: `Auf ${score} ändern`,
        range: 'Nur Zahlen von 0 bis 100.',
        done: 'Fertig. Du kannst diese Seite schließen.',
        closing: 'Fertig. Diese Seite schließt sich gleich.',
        unsure: 'Schau nach, ob deine Bewertung angekommen ist.',
        whole: 'Ganze Seite zeigen',
        opening: 'Album wird geöffnet …',
        pick: rated ? `Wähl das Album aus, dem du ${score} geben willst.` : 'Wähl das Album aus.',
        none: 'AOTY hat dieses Album nicht gefunden. Vielleicht schreibt es sich dort anders.',
        signIn: `Melde dich an und gib die ${score} dann in Spotifast noch einmal ein.`,
      }
    : {
        check: 'Check the number and click the button.',
        change: `Change to ${score}`,
        range: 'Numbers from 0 to 100 only.',
        done: 'Done. You can close this page.',
        closing: 'Done. This page closes in a moment.',
        unsure: 'Check whether your rating arrived.',
        whole: 'Show the whole page',
        opening: 'Opening the album …',
        pick: rated ? `Choose the album you want to give ${score}.` : 'Choose the album.',
        none: 'No album found here. The site may spell it differently.',
        signIn: `Sign in, then enter ${score} in Spotifast again.`,
      };

  const make = (tag, id, text) => {
    const element = document.createElement(tag);
    if (id) element.id = id;
    if (text) element.textContent = text;
    return element;
  };

  const style = make('style');
  style.textContent = `
    #spotifast-card { position: fixed; inset: 0; z-index: 2147483000; overflow: auto;
      display: flex; background: #17191c; color: #fff; font: 15px/1.45 Roboto, Arial, sans-serif; }
    #spotifast-inner { margin: auto; padding: 32px 24px; width: 320px; text-align: center; }
    #spotifast-inner img { width: 260px; height: 260px; object-fit: cover; border-radius: 8px;
      display: block; margin: 0 auto 20px; }
    #spotifast-title { font-size: 22px; font-weight: 700; line-height: 1.25; }
    #spotifast-artist { color: #b5bac1; margin: 4px 0 22px; }
    #spotifast-inner #ratingContainer { float: none !important; display: flex; justify-content: center;
      align-items: center; min-height: 48px; }
    #spotifast-inner .ratingTextBox, #spotifast-inner #updateValue { box-sizing: border-box; width: 84px;
      height: 46px; font-size: 22px; font-weight: 700; color: #fff; background: #2b2e33;
      border: 1px solid #4b5058; border-radius: 8px; vertical-align: middle; text-align: center; }
    #spotifast-inner .smallButton, #spotifast-inner .editRating { box-sizing: border-box; height: 46px;
      line-height: 46px; padding: 0 24px; font-size: 16px; font-weight: 700; color: #000;
      background: #1ed760; border: 0; border-radius: 23px; cursor: pointer; vertical-align: middle; }
    #spotifast-inner .ratingBlock { width: 64px; padding: 0; margin: 0; }
    #spotifast-inner .ratingBlock .rating { font-size: 26px; font-weight: 700; color: #fff; }
    #spotifast-inner .ratingBlock .ratingBar { width: 64px; }
    #spotifast-note { color: #b5bac1; margin: 16px 0 26px; min-height: 22px; }
    #spotifast-whole { background: none; border: 0; padding: 4px; color: #8d939c; font-size: 13px;
      text-decoration: underline; cursor: pointer; }
    #spotifast-bar { position: sticky; top: 0; z-index: 2147483000; padding: 12px 20px; text-align: center;
      background: #1ed760; color: #000; font: 700 15px/1.4 Roboto, Arial, sans-serif; }`;

  const bar = (text) => {
    document.head.append(style);
    document.body.prepend(make('div', 'spotifast-bar', text));
  };

  // Nothing shows until it is clear what to: the album, its card, or the
  // site's own page. The page is never kept away for long.
  const curtain = make('style');
  curtain.textContent = `
    html { visibility: hidden !important; background: #17191c !important; }
    html::before { content: '${words.opening}'; visibility: visible; position: fixed; inset: 0;
      z-index: 2147483000; display: flex; align-items: center; justify-content: center;
      background: #17191c; color: #b5bac1; font: 15px/1.45 Roboto, Arial, sans-serif; }`;
  const show = () => curtain.remove();
  const root = document.documentElement;
  const search = location.pathname.startsWith('/search') || (root && root.dataset.spotifastSearch);
  if (!search && !rated) return;
  if (root) root.append(curtain);
  setTimeout(show, 8000);
  const ready = (go) => {
    if (document.readyState !== 'loading') go();
    else document.addEventListener('DOMContentLoaded', go, { once: true });
  };

  // The search: the rating goes along to the album.
  if (search) {
    // The album takes the search's place in the history: a browser lets a
    // page close itself only while it is the only one its tab has shown.
    const open = (address) => {
      const album = new URL(address, location.href);
      album.hash = rated ? `spotifast-rating=${score}` : '';
      location.replace(album.href);
    };
    // A name as the site's links write it, without what they may leave out.
    const plain = (text) =>
      text
        .normalize('NFKD')
        .toLowerCase()
        .replace(/[\u0300-\u036f'\u2019.]/g, '')
        .split(/[^a-z0-9]+/)
        .filter((word) => word !== 'and')
        .join('');
    // The albums under `root`, by their number: /album/123-artist-title.php
    const albums = (root) => {
      const found = new Map();
      for (const link of root.querySelectorAll('a[href*="/album/"]')) {
        const part = /\/album\/(\d+)(?:-([^/.?#]*))?/.exec(link.href);
        if (part && !found.has(part[1])) found.set(part[1], { address: link.href, name: plain(part[2] || '') });
      }
      return found;
    };
    // With every artist, or with the first alone.
    const artist = wanted.get('artist') || '';
    const title = wanted.get('title') || '';
    const names = [artist, artist.split(/ & |, /)[0]].map((by) => plain(`${by} ${title}`));
    // Opens the album if only one can be meant; else says how many there are.
    const look = () => {
      const all = [...albums(document).values()];
      const exact = all.filter((album) => album.name && names.includes(album.name));
      if (exact.length === 1) return open(exact[0].address);
      const listed = new Map();
      for (const block of document.querySelectorAll('.albumBlock, .searchResultsRow')) {
        for (const [number, album] of albums(block)) listed.set(number, album);
      }
      const results = listed.size ? [...listed.values()] : all;
      if (!exact.length && results.length === 1) return open(results[0].address);
      return results.length;
    };
    ready(() => {
      const found = look();
      if (found === undefined) return;
      show();
      // Without the site's search field, this is a check of the browser.
      if (found || document.getElementById('searchT')) bar(found ? words.pick : words.none);
    });
    // Any album chosen by hand takes the rating along, too.
    if (!rated) return;
    document.addEventListener('click', (event) => {
      const link = event.target.closest('a[href*="/album/"]');
      if (!link || event.button || event.ctrlKey || event.shiftKey || event.metaKey || event.altKey) return;
      event.preventDefault();
      open(link.href);
    });
    return;
  }

  ready(() => {
    show();
    const container = document.getElementById('ratingContainer');
    const title = document.querySelector('.albumTitle');
    if (!title) return; // Not an album: a check of the browser, or an error.
    if (!container) {
      bar(words.signIn);
      return;
    }

    const card = make('div', 'spotifast-card');
    const inner = make('div', 'spotifast-inner');
    const cover = document.querySelector('.albumTopBox.cover img');
    if (cover) inner.append(cover.cloneNode());
    inner.append(make('div', 'spotifast-title', title.textContent.trim()));
    const artist = document.querySelector('.albumHeadline .artist');
    inner.append(make('div', 'spotifast-artist', artist ? artist.textContent.trim() : ''));

    // The site's own field and button, moved and not copied, so that they
    // keep working as they do on the page.
    const place = document.createComment('spotifast');
    container.replaceWith(place);
    const note = make('div', 'spotifast-note', words.check);
    const whole = make('button', 'spotifast-whole', words.whole);
    inner.append(container, note, whole);
    card.append(inner);
    document.head.append(style);
    document.body.append(card);
    // A reload shows the whole page again.
    history.replaceState(null, '', location.pathname + location.search);

    const field = () => container.querySelector('#updateValue') || container.querySelector('#value');
    const current = container.querySelector('#currentRatingBlock');
    let change = null;
    let filled = null;
    let sent = null;

    const watch = new MutationObserver(() => settle());
    const settle = () => {
      const input = field();
      if (input && input !== filled && (input.id === 'updateValue' || !current)) {
        filled = input;
        input.value = score;
        note.textContent = words.check;
        input.addEventListener('input', () => {
          const typed = input.value.trim();
          const fine = /^\d{1,3}$/.test(typed) && Number(typed) <= 100;
          note.textContent = fine ? words.check : words.range;
        });
        input.focus();
      } else if (sent !== null && !input && !container.querySelector('.fa-spinner')) {
        watch.disconnect();
        finish();
      }
    };
    // The page closes only once the site shows the rating that was sent. A
    // browser keeps it when its tab has shown other pages before.
    const finish = () => {
      if (!(container.textContent.match(/\d+/g) || []).includes(sent)) {
        note.textContent = words.unsure;
        return;
      }
      note.textContent = words.closing;
      setTimeout(() => {
        if (!card.isConnected) return;
        window.close();
        setTimeout(() => {
          note.textContent = words.done;
        }, 1000);
      }, 1500);
    };
    container.addEventListener(
      'click',
      (event) => {
        if (!event.target.closest('.insertRating, .updateRating')) return;
        const input = field();
        sent = input ? String(Number(input.value)) : null;
      },
      true,
    );

    if (current) {
      const there = current.querySelector('.ratingValue');
      if (there && there.textContent.trim() === score) {
        note.textContent = words.done;
      } else {
        // The site changes a rating in a form of its own, which this button
        // opens: the site listens for clicks on its class and reads its ID.
        const album = container.querySelector('.insertRating');
        change = make('button', album ? album.id : '', words.change);
        change.className = 'editRating';
        current.style.display = 'none';
        container.append(change);
        note.textContent = '';
      }
    }
    watch.observe(container, { childList: true, subtree: true });
    settle();

    whole.addEventListener('click', () => {
      watch.disconnect();
      place.replaceWith(container);
      if (current) current.style.display = '';
      if (change) change.remove();
      card.remove();
      style.remove();
    });
  });
})();
