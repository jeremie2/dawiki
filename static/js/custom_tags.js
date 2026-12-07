// ::::::::::::::::::::::::::::::::::::::
// ::::::::::::::::::::::: CUSTOM TAGS ::
// ::::::::::::::::::::::::::::::::::::::

// Recognize only standalone index tags, in a paragraph made entirely of them.
function wikiParagraphIndexLevel(token) {
    if (token.type !== 'paragraph') return null;
    let maxLevel = 0;
    for (const line of token.raw.trim().split(/\r?\n/)) {
        const index = /^\[IND(?:-([23]))?\]$/.exec(line.trim());
        if (!index) return null;
        maxLevel = Math.max(maxLevel, Number(index[1] || 1));
    }
    return maxLevel || null;
}

function escapeWikiHtml(value) {
    return value.replace(/[&<>"']/g, ch => ({
        '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;'
    })[ch]);
}

function renderWikiPreview(markdown) {
    const tokens = marked.lexer(markdown);
    let maxLevel = 0;
    const headingLevels = [];
    marked.walkTokens(tokens, token => {
        if (token.type === 'heading') headingLevels.push(token.depth);
        maxLevel = Math.max(maxLevel, wikiParagraphIndexLevel(token) || 0);
    });
    let inserted = false;
    marked.walkTokens(tokens, token => {
        if (inserted || wikiParagraphIndexLevel(token) !== maxLevel
            || !headingLevels.some(level => level <= maxLevel)) return;
        // Replace the paragraph token, not arbitrary text in rendered HTML.
        Object.assign(token, { type: 'html', text: `<div data-wiki-index="${maxLevel}"></div>`, tokens: [] });
        inserted = true;
    });
    return marked.parser(tokens);
}

// ::::::::::::::::::::::::::::::::::::::
// :::::::::::::::::::::: TOC :::::::::::
// ::::::::::::::::::::::::::::::::::::::

// :::::::::::::::::::::: HELPER FUNCTION to build ordered lists

function generateTocOl(headings) {
  let tocHtml = '<ol>';
  let currentLevel = 1;

  headings.forEach((heading, index) => {
    const uniqueId = 'heading-paragraph-' + index;
    heading.id = uniqueId;

    // Extracts the level from the tag, e.g. "h2" -> 2.
    const level = parseInt(heading.tagName.substring(1));

    // Scende di livello: h1 -> h2 -> h3
    if (level > currentLevel) {
      while (level > currentLevel) {
        tocHtml += '<ol>';
        currentLevel++;
      }
    }
    // Moves up a level: h3 -> h2 -> h1.
    else if (level < currentLevel) {
      while (level < currentLevel) {
        tocHtml += '</ol></li>';
        currentLevel--;
      }
    }
    // On the same level as the previous title.
    else if (index > 0) {
      tocHtml += '</li>';
    }

    tocHtml += `<li><a href="#${uniqueId}">${escapeWikiHtml(heading.textContent)}</a>`;
  });

  // Closes all open lists.
  while (currentLevel > 0) {
    tocHtml += '</ol>';

    if (currentLevel > 1) {
      tocHtml += '</li>';
    }

    currentLevel--;
  }

  return tocHtml;
}

// :::::::::::::::::::::: MAIN FUNCTION toc

function generateTableOfContents(previewArea) {
  const placeholder = previewArea.querySelector('[data-wiki-index]');
  const sidebarToc = document.getElementById('sidebar-toc');
  if (sidebarToc) {
    sidebarToc.innerHTML = "";
    sidebarToc.classList.remove('has-toc');
  }
  if (!placeholder) return "";
  const maxLevel = Number(placeholder.dataset.wikiIndex);
  if (![1, 2, 3].includes(maxLevel)) return "";

  const selectors = [];

  for (let i = 1; i <= maxLevel; i++) {
    selectors.push('h' + i);
  }

  const headings = previewArea.querySelectorAll(selectors.join(', '));

  if (headings.length === 0) return "";

  const tocOl = generateTocOl(headings);

  const detailsTocHtml = `
    <details class="toc-container mobile-only-toc">
      <summary style="cursor:pointer; user-select:none;">
        <strong>Indice</strong>
      </summary>
      ${tocOl}
    </details>
  `;

  placeholder.outerHTML = detailsTocHtml;

  // Sidebar is populated and made visible only if an index exists.
  if (sidebarToc) {
    sidebarToc.innerHTML = `
      <div class="desktop-only-toc">
        ${tocOl}
      </div>
    `;

    sidebarToc.classList.add('has-toc');
  }

  const detailsEl = previewArea.querySelector('.toc-container');

  if (detailsEl) {
    detailsEl.querySelectorAll('a').forEach(link => {
      link.addEventListener('click', () => {
        detailsEl.open = false;
      });
    });
  }

  return tocOl;
}
