"use client"

import { Toggle as TogglePrimitive } from "@base-ui/react/toggle"
import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"

const toggleVariants = cva(
  "group/toggle inline-flex items-center justify-center gap-1 rounded-control text-[13px] font-medium whitespace-nowrap transition-[background-color,color,box-shadow,border-color] duration-120 outline-none hover:bg-pill hover:text-foreground focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/55 disabled:pointer-events-none disabled:opacity-50 aria-invalid:border-destructive aria-invalid:ring-destructive/20 aria-pressed:bg-pill data-[state=on]:bg-pill dark:aria-invalid:ring-destructive/40 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-3.5",
  {
    variants: {
      variant: {
        default: "bg-transparent",
        outline: "border border-line bg-transparent hover:bg-pill",
        segmented:
          "rounded-control bg-transparent font-normal text-ctl-fg hover:bg-transparent hover:text-foreground aria-pressed:bg-(--seg-thumb) aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-(--seg-edge)",
        nav: "rounded-control bg-transparent font-normal text-ctl-fg hover:bg-transparent hover:text-foreground aria-pressed:bg-(--seg-thumb) aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-(--seg-edge)",
        "nav-side":
          "rounded-control bg-transparent font-normal text-fg-2 hover:bg-pill hover:text-foreground aria-pressed:bg-(--side-active) aria-pressed:font-medium aria-pressed:text-foreground aria-pressed:shadow-(--seg-edge)",
      },
      size: {
        default:
          "h-7 min-w-7 px-2.5 has-data-[icon=inline-end]:pr-2 has-data-[icon=inline-start]:pl-2",
        sm: "h-6.5 min-w-6.5 rounded-control px-2.5 text-xs has-data-[icon=inline-end]:pr-1.5 has-data-[icon=inline-start]:pl-1.5 [&_svg:not([class*='size-'])]:size-3.5",
        lg: "h-8 min-w-8 px-3 has-data-[icon=inline-end]:pr-2 has-data-[icon=inline-start]:pl-2",
        segmented: "h-6.5 gap-1.5 rounded-control px-2.5 text-xs [&_svg:not([class*='size-'])]:size-3.5",
        nav: "h-6.5 gap-1.5 rounded-control px-3 text-[13px]",
        "nav-side": "h-8 justify-start gap-2 rounded-control px-2.5 text-left text-[13px]",
      },
    },
    defaultVariants: {
      variant: "default",
      size: "default",
    },
  }
)

function Toggle({
  className,
  variant = "default",
  size = "default",
  ...props
}: TogglePrimitive.Props & VariantProps<typeof toggleVariants>) {
  return (
    <TogglePrimitive
      data-slot="toggle"
      className={cn(toggleVariants({ variant, size, className }))}
      {...props}
    />
  )
}

export { Toggle, toggleVariants }
