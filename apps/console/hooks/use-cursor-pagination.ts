import { useState } from "react";

export function useCursorPagination(nextCursor: string | null | undefined) {
  const [pageSize, setPageSize] = useState(20);
  const [cursors, setCursors] = useState<(string | undefined)[]>([undefined]);
  const pageIndex = cursors.length - 1;

  return {
    cursor: cursors[pageIndex],
    pageSize,
    options: { pageIndex, pageSize, hasNextPage: !!nextCursor },
    reset: () => setCursors([undefined]),
    change: (next: { pageIndex: number; pageSize: number }) => {
      if (next.pageSize !== pageSize) {
        setPageSize(next.pageSize);
        setCursors([undefined]);
      } else if (next.pageIndex === pageIndex + 1 && nextCursor) {
        setCursors((current) =>
          current.length - 1 === pageIndex ? [...current, nextCursor] : current,
        );
      } else if (next.pageIndex < pageIndex) {
        setCursors((current) => current.slice(0, next.pageIndex + 1));
      }
    },
  };
}
