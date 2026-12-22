#!/usr/bin/env python3
"""
将原版 llm_wiki 项目中的 .llm-wiki/lancedb 向量表（wiki_chunks_v2 或 wiki_vectors）
一次性导出为 .llm-wiki/lancedb_export.jsonl。
新版 LLM Wiki（SQLite WAL 向量引擎）打开该项目时会自动静默导入，无需重新调用 Embedding API。

用法：
  pip install lancedb
  python3 scripts/export_lancedb_vectors.py /path/to/your_wiki_project
"""

import json
import os
import sys


def main() -> None:
    if len(sys.argv) < 2:
        print("用法: python3 export_lancedb_vectors.py <project_dir> [output_jsonl]")
        sys.exit(1)

    project_dir = sys.argv[1]
    lancedb_dir = os.path.join(project_dir, ".llm-wiki", "lancedb")
    out_path = (
        sys.argv[2]
        if len(sys.argv) >= 3
        else os.path.join(project_dir, ".llm-wiki", "lancedb_export.jsonl")
    )

    if not os.path.isdir(lancedb_dir):
        print(f"未找到 LanceDB 目录: {lancedb_dir}")
        sys.exit(1)

    import lancedb  # type: ignore

    db = lancedb.connect(lancedb_dir)
    tables = db.table_names()
    table_name = (
        "wiki_chunks_v2"
        if "wiki_chunks_v2" in tables
        else ("wiki_vectors" if "wiki_vectors" in tables else None)
    )
    if not table_name:
        print(f"LanceDB 中未找到 wiki_chunks_v2 或 wiki_vectors，现有表: {tables}")
        sys.exit(1)

    table = db.open_table(table_name)
    arrow_tbl = table.to_arrow()
    rows = arrow_tbl.to_pylist()
    count = 0
    with open(out_path, "w", encoding="utf-8") as f:
        for row in rows:
            vec = row.get("vector")
            page_id = row.get("page_id")
            if not page_id or not vec:
                continue
            item = {
                "page_id": page_id,
                "chunk_index": int(row.get("chunk_index", 0)),
                "chunk_text": str(row.get("chunk_text") or ""),
                "heading_path": str(row.get("heading_path") or ""),
                "vector": [float(x) for x in vec],
            }
            f.write(json.dumps(item, ensure_ascii=False) + "\n")
            count += 1

    print(f"已从 {table_name} 导出 {count} 条向量至: {out_path}")
    print("打开新版 LLM Wiki 加载该项目时将自动导入 SQLite 向量库。")


if __name__ == "__main__":
    main()
