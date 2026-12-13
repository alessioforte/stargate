import { Skeleton } from "@mantine/core";
import { Link } from "react-router";
import classes from "./home.module.css";

interface MetricCardProps {
  detail: string;
  icon: React.ReactNode;
  label: string;
  loading: boolean;
  to: string;
  value?: number;
}

function MetricCard({
  detail,
  icon,
  label,
  loading,
  to,
  value,
}: MetricCardProps) {
  return (
    <Link to={to} className={classes.stat}>
      <div className={classes.statHead}>
        {label}
        {icon}
      </div>
      <div className={classes.statBody}>
        {loading ? (
          <Skeleton h={26} w={48} />
        ) : (
          <div className={classes.statValue}>
            {value?.toLocaleString() ?? "—"}
          </div>
        )}
        <div className={classes.statDetail}>{detail}</div>
      </div>
    </Link>
  );
}

export default MetricCard;
