import { Button as ButtonPrimitive } from "@base-ui/react/button"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

const buttonVariants = cva(
  "group/button inline-flex shrink-0 items-center justify-center rounded-button border border-transparent bg-clip-padding text-[13px] font-medium whitespace-nowrap transition-[background-color,border-color,color,box-shadow,opacity] duration-120 outline-none select-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/55 disabled:pointer-events-none disabled:opacity-50 aria-invalid:border-destructive aria-invalid:ring-2 aria-invalid:ring-destructive/20 dark:aria-invalid:border-destructive/50 dark:aria-invalid:ring-destructive/40 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-3.5",
  {
    variants: {
      variant: {
        default: "bg-primary text-primary-foreground hover:opacity-92 active:opacity-85",
        outline:
          "border-line bg-card text-foreground shadow-(--action-edge) hover:border-faint hover:bg-card-2 active:bg-pill aria-expanded:bg-card-2 dark:hover:border-white/18",
        secondary:
          "bg-pill text-foreground hover:bg-pill-hover active:bg-accent aria-expanded:bg-pill-hover",
        ghost:
          "text-fg-2 hover:bg-pill hover:text-foreground active:bg-pill-hover aria-expanded:bg-pill aria-expanded:text-foreground",
        destructive:
          "bg-destructive text-white hover:opacity-90 active:opacity-85 focus-visible:border-destructive/60 focus-visible:ring-destructive/30 dark:text-background",
        "destructive-soft":
          "border-line bg-card text-destructive shadow-(--action-edge) hover:border-destructive/30 hover:bg-destructive-soft hover:text-destructive active:bg-destructive/18 focus-visible:border-destructive/50 focus-visible:ring-destructive/25",
        link: "text-primary underline-offset-4 hover:underline",
        title:
          "min-w-0 shrink border-0 bg-transparent text-foreground select-text hover:decoration-dashed hover:underline hover:decoration-line hover:underline-offset-4 focus-visible:decoration-dashed focus-visible:underline focus-visible:underline-offset-4",
        toolbar: "text-ctl-fg hover:bg-pill-hover hover:text-foreground active:bg-accent",
        add: "bg-ink text-primary-foreground hover:opacity-90 active:opacity-85 dark:bg-pill-hover dark:text-foreground",
      },
      size: {
        default:
          "h-7 gap-1.5 rounded-button px-3 text-[13px] has-data-[icon=inline-end]:pr-2.5 has-data-[icon=inline-start]:pl-2.5 [&_svg:not([class*='size-'])]:size-3.5",
        xs: "h-6 gap-1 rounded-control px-2 text-xs in-data-[slot=button-group]:rounded-button has-data-[icon=inline-end]:pr-1.5 has-data-[icon=inline-start]:pl-1.5 [&_svg:not([class*='size-'])]:size-3",
        sm: "h-6.5 gap-1.5 rounded-control px-2.5 text-xs in-data-[slot=button-group]:rounded-button has-data-[icon=inline-end]:pr-2 has-data-[icon=inline-start]:pl-2 [&_svg:not([class*='size-'])]:size-3.5",
        lg: "h-8 gap-1.5 rounded-button px-3.5 text-[13px] has-data-[icon=inline-end]:pr-3 has-data-[icon=inline-start]:pl-3 [&_svg:not([class*='size-'])]:size-4",
        title: "h-auto min-h-7 justify-start rounded-control p-0 text-lg leading-tight font-semibold",
        icon: "size-7 rounded-button [&_svg:not([class*='size-'])]:size-4",
        "icon-xs":
          "size-6 rounded-control in-data-[slot=button-group]:rounded-button [&_svg:not([class*='size-'])]:size-3",
        "icon-sm":
          "size-7 rounded-button in-data-[slot=button-group]:rounded-button [&_svg:not([class*='size-'])]:size-4",
        "icon-lg": "size-8 rounded-button [&_svg:not([class*='size-'])]:size-4",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)

function Button({
  className,
  variant = "default",
  size = "default",
  ...props
}: ButtonPrimitive.Props & VariantProps<typeof buttonVariants>) {
  return (
    <ButtonPrimitive
      data-slot="button"
      className={cn(buttonVariants({ variant, size, className }))}
      {...props}
    />
  )
}

export { Button, buttonVariants }
