# Semantic PDF Search Engine

End-to-end semantic search system for PDFs using vector embeddings and Qdrant, with precise in-document highlight rendering in the browser.

This project enables users to query a PDF using natural language and instantly see relevant passages highlighted directly within the rendered document.

---

## Overview

Traditional PDF search relies on keyword matching. This system implements semantic search by:

1. Extracting text from PDF documents, with each word's position on the page  
2. Splitting the text into small chunks within larger paragraph chunks (parent-child)  
3. Embedding the small chunks and indexing them in Qdrant, with each paragraph's highlight rectangles  
4. Performing similarity search on user queries  
5. Returning the matching paragraphs' rectangles  
6. Rendering and highlighting results in the browser  

The result is a full-stack retrieval pipeline from document ingestion to interactive visualization.

---

## Architecture

```
PDF Document
     ↓
Text Extraction (pdf_oxide: text + word positions)
     ↓
Parent-Child Chunking + Highlight Rectangles per Chunk
     ↓
Embedding Generation
     ↓
Qdrant Vector Index (vectors + rectangles as payload)
     ↓
User Query → Embedding
     ↓
Vector Similarity Search (child hits → their parents)
     ↓
Frontend Highlighting (pdf.js)
```

### Key Components

- **Text Extraction**: pdf_oxide gives each page's text with paragraph and heading breaks, and every word's position  
- **Chunking**: paragraph-sized parents, cut into small children; chunks can run over a page break (see `eval/strategies.md`)  
- **Highlight Positions**: at upload, each chunk is found among the page's words and its lines are stored as rectangles  
- **Vector Search**: children are searched in Qdrant; each hit returns its parent and the parent's stored rectangles  
- **Frontend Rendering**: Displays PDF and overlays dynamic highlight regions using pdf.js  

---

## Features

- Semantic similarity search over PDF documents  
- Highlighting from rectangles stored at upload, so search reads no PDF  
- Evaluation harness for extraction, chunking and retrieval (`cargo run --release --bin eval -- --help`)  
- CLI for document ingestion and querying  
- Dockerized vector database setup  
- Interactive browser-based PDF rendering  

---

## Tech Stack

### Backend
- Rust  
- pdf_oxide (text and positions)  
- fastembed (MiniLM embeddings)  
- Qdrant (vector database)  

### Frontend
- pdf.js  
- JavaScript  

### Infrastructure
- Docker  

---

## Quick Start

### Prerequisites

- Docker  
- Rust  
- Only for the extraction eval (`eval extraction`, which compares against pdfium): a Pdfium binary in the project root,
  https://github.com/paulocoutinhox/pdfium-lib/releases. The app does not need it.  

---

### 1. Start Qdrant

```bash
docker pull qdrant/qdrant

docker run -p 6333:6333 -p 6334:6334 \
  -v "$(pwd)/qdrant_storage:/qdrant/storage:z" \
  qdrant/qdrant
```

---

### 2. Build

```bash
cargo build
```

---

### 3. Run Web App

```bash
cargo run --bin app
```

---

### 4. Run CLI

```bash
cargo run --bin repl
```

---

## CLI Commands

```bash
file <filename.pdf>    # Extract and embed PDF into Qdrant
search <filename.pdf>  # Query indexed document
serve <filename.pdf>   # Render PDF in browser
```

---

## Design Considerations

- Chunk sizing affects embedding accuracy and retrieval precision  
- Bounding box recovery requires preserving positional metadata during extraction  
- Fuzzy search improves robustness against tokenization or chunk-boundary issues  
- Vector search enables semantic retrieval beyond exact keyword matching  

---

## Future Improvements

- REST API layer for external integrations
- Hybrid Keyword + Semantic search retrieval functionality for more rich query matches  
- Support for multiple embedding models  
- Pagination and multi-document indexing  
- Query latency benchmarking  
- Authentication + multi-user support  

---

## License

MIT License
