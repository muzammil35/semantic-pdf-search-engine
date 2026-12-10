# Chunking strategies

How each strategy in `src/strategies.rs` turns a book's pages into chunks. The numbers in capitals are constants at the top of that file.

## What they all share

- **Input.** Each page's text after extraction. Wrapped lines are already joined, and a blank line (`\n\n`) marks a paragraph or heading break.
- **Page-local or cross-page.** Page-local strategies chunk each page on its own, so a chunk never crosses a page break. The `-xpage` versions join consecutive pages first, so a paragraph that runs onto the next page can stay in one chunk. Pages are joined with a paragraph break if the first page ends a sentence, and with a space if it stops mid-sentence. A chunk that crosses a page records one segment per page, so it can be highlighted on both.
- **No filter.** Every chunk is kept, including code, equations and short fragments. A filter that dropped short, symbol-heavy or code-like chunks was removed: it cost about 2.7% of the text, including real paragraphs, lemmas and command examples, and made no difference to retrieval.

## fixed-500

The chunker the app used before parent-child, kept as the baseline. text-splitter fills each chunk up to `FIXED_MAX` (500) characters. When it has to cut, it cuts at the biggest boundary that fits: a paragraph break, then a sentence end, then a word.

It's simple and fast. It ignores meaning, though: two topics end up in one chunk whenever they happen to fit in 500 characters, and a long paragraph gets cut wherever the limit falls.

## paragraph

One chunk per paragraph, using the paragraph breaks from extraction.

- A **heading** joins the paragraph after it. A heading here is a block of `HEADING_MAX` (100) characters or fewer that doesn't end with `.?!:`.
- A paragraph shorter than `PARAGRAPH_MIN` (200) characters joins the next one, so tiny paragraphs don't become chunks of their own.
- A paragraph longer than `PARAGRAPH_MAX` (1000) characters is split at sentence ends.

It works well when authors start a new paragraph for a new idea, which textbooks mostly do. It can't see a topic change inside a paragraph.

## semantic

Cuts where the meaning changes, judged by the embedding model rather than by layout.

1. Split the text into sentences. Fragments under 30 characters, such as list markers or a split at "e.g.", join the sentence before them.
2. At every boundary between two sentences, embed the `SEMANTIC_WINDOW` (2) sentences just before it and the 2 just after it, and measure how different the two are (1 − cosine similarity).
3. Cut at every boundary whose difference is in the top 15% for the book, above the `SEMANTIC_PERCENTILE` (85th percentile).
4. Split any chunk over `SEMANTIC_MAX` (1000) characters at its biggest difference. Merge any chunk under `SEMANTIC_MIN` (200) characters into the neighbour it's more similar to.

This is the only strategy that can find a topic change without a paragraph break. It's also the slowest, because every sentence window has to be embedded before chunking even starts. The percentile is a guess at how often topics change, and it's the main setting to tune.

## parent-child

Search with small chunks, but return the larger chunk each one belongs to.

- **Parents** are paragraph chunks, as above, but up to `PARENT_MAX` (1500) characters.
- **Children** come from cutting each parent into pieces of up to `CHILD_MAX` (300) characters with text-splitter.
- Only the children are embedded and searched. A hit is replaced by its parent, and several hits on the same parent count as one result.

The idea is that a small chunk gives a sharp embedding that matches a specific question, while the parent gives the reader enough context. The cost is more text per result, which is why the retrieval report shows characters returned.
